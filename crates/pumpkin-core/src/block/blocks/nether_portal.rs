use std::sync::Arc;

use pumpkin_data::{
    Block, BlockState, BlockStateId, Rotation,
    block_properties::{Axis, HorizontalAxis, NetherPortalLikeProperties},
    dimension::Dimension,
    entity::EntityType,
    environment_attribute::EnvironmentAttribute,
};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::{
    GameMode,
    math::{position::BlockPos, vector3::Vector3, wrap_degrees},
};
use rand::RngExt;
use uuid::Uuid;

use crate::{
    block::{
        BlockBehaviour, GetStateForNeighborUpdateArgs, OnEntityCollisionArgs, OnStateReplacedArgs,
        RandomTickArgs,
    },
    entity::{
        EntityBase,
        mob::spawn::{EntitySpawnReason, finalize_spawn},
        r#type::from_type,
    },
    world::{
        World,
        portal::nether::NetherPortal,
        spawner::natural_spawner::{any_player_close_enough_for_spawning, is_valid_spawn_floor},
    },
};

#[pumpkin_block("minecraft:nether_portal")]
pub struct NetherPortalBlock;

impl NetherPortalBlock {
    /// Gets the portal delay time based on entity type and gamemode
    #[must_use]
    pub fn get_portal_time(world: &Arc<World>, entity: &dyn EntityBase) -> u32 {
        let entity_type = entity.get_entity().entity_type;
        let level_info = world.level_info.load();
        match entity_type.id {
            id if id == EntityType::PLAYER.id => (world
                .get_player_by_id(entity.get_entity().entity_id))
            .map_or(80, |player| match player.gamemode.load() {
                GameMode::Creative => {
                    level_info.game_rules.players_nether_portal_creative_delay as u32
                }
                _ => level_info.game_rules.players_nether_portal_default_delay as u32,
            }),
            _ => 0,
        }
    }

    /// Vanilla `EntityTypes.ZOMBIFIED_PIGLIN.spawn(level, pos.above(), EntitySpawnReason.STRUCTURE)`
    /// in `NetherPortalBlock.randomTick`.
    fn spawn_zombified_piglin(world: &Arc<World>, pos: &BlockPos) -> bool {
        let mut bottom_pos = *pos;
        while bottom_pos.0.y >= world.min_y && world.get_block(&bottom_pos) == &Block::NETHER_PORTAL
        {
            bottom_pos = bottom_pos.down();
        }

        if !is_valid_spawn_floor(
            world.get_block_state(&bottom_pos),
            &EntityType::ZOMBIFIED_PIGLIN,
        ) {
            return false;
        }

        let spawn_pos = Vector3::new(
            f64::from(bottom_pos.0.x) + 0.5,
            f64::from(bottom_pos.0.y + 1),
            f64::from(bottom_pos.0.z) + 0.5,
        );
        let mob = from_type(
            &EntityType::ZOMBIFIED_PIGLIN,
            spawn_pos,
            world,
            Uuid::new_v4(),
        );
        let yaw = wrap_degrees(rand::rng().random::<f32>() * 360.0);
        let entity = mob.get_entity();
        entity.set_rotation(yaw, 0.0);
        entity.body_yaw.store(yaw);
        finalize_spawn(&mob, world, EntitySpawnReason::Structure, None);
        Self::admit_spawned_piglin(world, &mob)
    }

    fn admit_spawned_piglin(world: &Arc<World>, mob: &Arc<dyn EntityBase>) -> bool {
        let entity = mob.get_entity();
        let new_jockey_mount = mob
            .get_mob()
            .and_then(|m| m.get_mob_entity().peek_new_pending_vehicle());
        entity.set_portal_cooldown();

        if !world.spawn_entity(mob.clone()) {
            return false;
        }
        if let Some(m) = mob.get_mob()
            && m.get_mob_entity().living_entity.is_alive()
        {
            m.play_ambient_sound();
        }
        if let Some(vehicle) = entity.get_vehicle() {
            vehicle.get_entity().set_portal_cooldown();
        } else if let Some(mount) = new_jockey_mount
            && !mount.get_entity().is_removed()
            && world
                .get_entity_by_id(mount.get_entity().entity_id)
                .is_some()
        {
            mount.get_entity().set_portal_cooldown();
        }
        true
    }
}

impl BlockBehaviour for NetherPortalBlock {
    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let direction_axis = args.direction.to_axis();
        let state_axis = NetherPortalLikeProperties::from_state_id(args.state_id).axis;
        // Convert HorizontalAxis to Axis for comparison
        let state_axis_full: Axis = match state_axis {
            HorizontalAxis::X => Axis::X,
            HorizontalAxis::Z => Axis::Z,
        };
        // Vanilla logic: keep portal if direction is horizontal AND different from portal axis
        let is_horizontal_and_different =
            args.direction.is_horizontal() && direction_axis != state_axis_full;
        if is_horizontal_and_different
            || args.neighbor_state_id == args.state_id
            || NetherPortal::get_on_axis(args.world, args.position, state_axis)
                .is_some_and(|e| e.was_already_valid())
        {
            return args.state_id;
        }
        Block::AIR.default_state.id
    }

    fn random_tick(&self, args: RandomTickArgs<'_>) {
        if !args.world.should_spawn_monsters()
            || !args.world.environment_attributes().get_value_bool(
                EnvironmentAttribute::GameplayNetherPortalSpawnsPiglin,
                args.position,
            )
        {
            return;
        }

        let difficulty_id = args.world.level_info.load().difficulty as u32;
        if rand::rng().random_range(0..2000) >= difficulty_id
            || !any_player_close_enough_for_spawning(args.world, args.position)
        {
            return;
        }

        Self::spawn_zombified_piglin(args.world, args.position);
    }

    fn on_entity_collision(&self, args: OnEntityCollisionArgs<'_>) {
        let target_world =
            if args.world.dimension.minecraft_name == Dimension::THE_NETHER.minecraft_name {
                args.server.get_world_from_dimension(&Dimension::OVERWORLD)
            } else {
                args.server.get_world_from_dimension(&Dimension::THE_NETHER)
            };

        if Arc::ptr_eq(&target_world, args.world) {
            return;
        }

        tracing::debug!(
            "Nether portal collision at {:?}, targeting world {:?}",
            args.position,
            target_world.dimension.minecraft_name
        );
        args.entity.get_entity().try_use_portal(
            args.entity,
            target_world,
            *args.position,
            crate::world::portal::PortalType::Nether,
        );
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        // Remove from POI storage when portal block is replaced
        let mut poi_storage = args
            .world
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        poi_storage.remove(args.position);
    }

    fn rotate(
        &self,
        block: &Block,
        state_id: BlockStateId,
        rotation: Rotation,
    ) -> &'static BlockState {
        match rotation {
            Rotation::Clockwise90 | Rotation::CounterClockwise90 => {
                let mut props = NetherPortalLikeProperties::from_state_id(state_id);
                props.axis = match props.axis {
                    HorizontalAxis::X => HorizontalAxis::Z,
                    HorizontalAxis::Z => HorizontalAxis::X,
                };
                let new_state_id = props.to_state_id(block);
                BlockState::from_id(new_state_id)
            }
            _ => BlockState::from_id(state_id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::world;
    use pumpkin_data::attributes::Attributes;
    use pumpkin_data::item::Item;
    use pumpkin_world::chunk::ChunkData;
    use pumpkin_world::world::BlockFlags;
    use std::sync::atomic::Ordering;

    fn assert_spawned_piglin(world: &World) -> Result<(), Box<dyn std::error::Error>> {
        let entities = world.entities.load();
        let piglin = entities
            .iter()
            .find(|entity| entity.get_entity().entity_type == &EntityType::ZOMBIFIED_PIGLIN)
            .ok_or("expected spawned zombified piglin")?;

        let base = piglin.get_entity();
        assert_eq!(base.portal_cooldown.load(Ordering::Relaxed), 300);
        if let Some(vehicle) = base.get_vehicle() {
            // Chicken.positionRider aligns a mounted passenger's body yaw to the chicken's body yaw.
            assert_eq!(base.body_yaw.load(), vehicle.get_entity().body_yaw.load());
            assert_eq!(
                vehicle.get_entity().portal_cooldown.load(Ordering::Relaxed),
                300
            );
        } else {
            assert_eq!(base.body_yaw.load(), base.yaw.load());
        }

        let mob = piglin.get_mob().ok_or("expected Mob")?;
        let living = &mob.get_mob_entity().living_entity;
        let held = living.held_item_from_equipment();
        assert!(held.item.id == Item::GOLDEN_SWORD.id || held.item.id == Item::GOLDEN_SPEAR.id);
        let attrs = living
            .attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(
            attrs
                .get(&Attributes::ATTACK_DAMAGE.id)
                .is_some_and(|inst| inst
                    .modifiers
                    .iter()
                    .any(|m| m.id == "minecraft:base_attack_damage"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn portal_spawn_finalizes_zombified_piglin_with_weapon_and_floor_check()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let floor_pos = BlockPos::new(0, 63, 0);
        let portal_bottom = BlockPos::new(0, 64, 0);
        let portal_top = BlockPos::new(0, 65, 0);
        world
            .level
            .loaded_chunks
            .insert(floor_pos.chunk_position(), ChunkData::empty_sync(0, 0));

        world.set_block_state(
            &floor_pos,
            Block::OBSIDIAN.default_state.id,
            BlockFlags::empty(),
        );
        world.set_block_state(
            &portal_bottom,
            Block::NETHER_PORTAL.default_state.id,
            BlockFlags::empty(),
        );
        world.set_block_state(
            &portal_top,
            Block::NETHER_PORTAL.default_state.id,
            BlockFlags::empty(),
        );

        assert!(NetherPortalBlock::spawn_zombified_piglin(
            &world,
            &portal_top
        ));
        assert_spawned_piglin(&world)?;

        // Non-spawnable floor (`isValidSpawn`: bedrock) must reject the portal spawn.
        world.set_block_state(
            &floor_pos,
            Block::BEDROCK.default_state.id,
            BlockFlags::empty(),
        );
        assert!(!NetherPortalBlock::spawn_zombified_piglin(
            &world,
            &portal_top
        ));

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn portal_spawn_cancelled_mount_still_sets_new_chicken_cooldown()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::test_support, passive::chicken::ChickenEntity};
        use crate::plugin::{
            BoxFuture, EventPriority, EventRwHandler,
            api::events::entity::entity_mount::EntityMountEvent,
        };
        use crate::server::Server;

        struct CancelMountOn(i32);

        impl EventRwHandler<EntityMountEvent> for CancelMountOn {
            fn handle<'a>(
                &'a self,
                _server: &'a Arc<Server>,
                event: &'a mut EntityMountEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.mount_id == self.0 {
                        event.cancelled = true;
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = Vector3::new(0.5, 64.0, 0.5);
        let chicken = from_type(&EntityType::CHICKEN, pos, &world, Uuid::new_v4());
        let piglin = from_type(&EntityType::ZOMBIFIED_PIGLIN, pos, &world, Uuid::new_v4());
        let mob = piglin.get_mob().ok_or("expected Mob")?;
        mob.as_zombie()
            .ok_or("expected ZombieEntityBase")?
            .set_baby(true);
        mob.get_mob_entity().set_pending_vehicle(chicken.clone());

        server
            .plugin_manager
            .register_blocking::<EntityMountEvent, _>(
                Arc::new(CancelMountOn(chicken.get_entity().entity_id)),
                EventPriority::Normal,
                None,
            );

        assert!(NetherPortalBlock::admit_spawned_piglin(&world, &piglin));
        assert!(!piglin.get_entity().has_vehicle());
        assert!(!chicken.get_entity().has_passengers());
        assert_eq!(
            chicken.get_entity().portal_cooldown.load(Ordering::Relaxed),
            300
        );
        let chicken_ref = chicken
            .cast_any()
            .downcast_ref::<ChickenEntity>()
            .ok_or("expected ChickenEntity")?;
        assert!(!chicken_ref.is_chicken_jockey());

        server.shutdown().await;
        Ok(())
    }
}
