use std::sync::Arc;

use crate::block::{
    BlockBehaviour, CanPlaceAtArgs, GetStateForNeighborUpdateArgs, OnLandedUponArgs, OnPlaceArgs,
    OnScheduledTickArgs, PathComputationType, RandomTickArgs, push_entities_up,
};
use crate::entity::EntityBase;
use crate::plugin::api::events::block::farmland_trample::FarmlandTrampleEvent;
use crate::world::World;
use pumpkin_data::block_properties::FarmlandLikeProperties;
use pumpkin_data::tag;
use pumpkin_data::tag::Taggable;
use pumpkin_data::{Block, BlockDirection, BlockState, BlockStateId};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockAccessor;
use pumpkin_world::world::BlockFlags;
use rand::RngExt;

type FarmlandProperties = FarmlandLikeProperties;

#[pumpkin_block("minecraft:farmland")]
pub struct FarmlandBlock;

impl BlockBehaviour for FarmlandBlock {
    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        if !can_place_at(args.world.as_ref(), args.position) {
            turn_to_base_block(None, args.state_id.to_state(), args.world, args.position);
        }
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        if !can_place_at(args.world, args.position) {
            return Block::DIRT.default_state.id;
        }
        args.block.default_state.id
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if args.direction == BlockDirection::Up && !can_place_at(args.world, args.position) {
            args.world
                .schedule_block_tick(args.block, *args.position, 1, TickPriority::Normal);
        }
        args.state_id
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        can_place_at(args.block_accessor, args.position)
    }

    fn on_landed_upon(&self, args: OnLandedUponArgs<'_>) {
        if args.entity.get_living_entity().is_some() {
            let entity = args.entity.get_entity();
            let pos = entity.get_on_pos_legacy();
            let (block, state) = args.world.get_block_and_state(&pos);
            if block == &Block::FARMLAND
                && f64::from(rand::rng().random::<f32>()) < args.fall_distance - 0.5
            {
                let can_trample = args.entity.get_player().map_or_else(
                    || args.world.level_info.load().game_rules.mob_griefing,
                    |player| !args.world.is_in_spawn_protection(player, &pos),
                );
                let dim = entity.entity_dimension.load();
                if can_trample
                    && dim.width * dim.width * dim.height > 0.512f32
                    && args
                        .world
                        .fire_block_event(
                            &pos,
                            &Block::FARMLAND,
                            FarmlandTrampleEvent::new(args.world.clone(), pos, entity.entity_id),
                        )
                        .is_some()
                {
                    turn_to_base_block(Some(args.entity), state, args.world, &pos);
                }
            }
        }
        args.entity
            .cause_fall_damage(args.entity, args.fall_distance, 1.0);
    }

    fn random_tick(&self, args: RandomTickArgs<'_>) {
        let mut props = FarmlandProperties::from_state_id(args.state_id);
        if args.world.is_raining_at(&args.position.up())
            || is_water_nearby(args.world, args.position)
        {
            if props.moisture < 7 {
                let event =
                    crate::plugin::api::events::block::moisture_change::MoistureChangeEvent::new(
                        *args.position,
                        args.world.clone(),
                        7,
                    );
                let Some(event) = args
                    .world
                    .fire_block_event(args.position, args.block, event)
                else {
                    return;
                };
                props.moisture = event.new_moisture.clamp(0, 7) as u8;
                args.world.set_block_state(
                    args.position,
                    props.to_state_id(args.block),
                    BlockFlags::NOTIFY_LISTENERS,
                );
            }
        } else if props.moisture == 0 {
            if !should_maintain_farmland(args.world.as_ref(), args.position) {
                turn_to_base_block(None, args.state_id.to_state(), args.world, args.position);
            }
        } else {
            let event =
                crate::plugin::api::events::block::moisture_change::MoistureChangeEvent::new(
                    *args.position,
                    args.world.clone(),
                    (props.moisture as i32 - 1).clamp(0, 7),
                );
            let Some(event) = args
                .world
                .fire_block_event(args.position, args.block, event)
            else {
                return;
            };
            props.moisture = event.new_moisture.clamp(0, 7) as u8;
            args.world.set_block_state(
                args.position,
                props.to_state_id(args.block),
                BlockFlags::NOTIFY_LISTENERS,
            );
        }
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}

fn turn_to_base_block(
    source_entity: Option<&dyn EntityBase>,
    state: &BlockState,
    world: &Arc<World>,
    pos: &BlockPos,
) {
    let new_state = Block::DIRT.default_state;
    push_entities_up(world, state, new_state, pos);
    world.set_block_state(pos, new_state.id, BlockFlags::NOTIFY_ALL);
    world.block_change_event(source_entity, pos, new_state);
}

fn should_maintain_farmland(world: &dyn BlockAccessor, block_pos: &BlockPos) -> bool {
    world
        .get_block(&block_pos.up())
        .has_tag(&tag::Block::MINECRAFT_MAINTAINS_FARMLAND)
}

fn can_place_at(world: &dyn BlockAccessor, block_pos: &BlockPos) -> bool {
    let above_pos = block_pos.up();
    let state = world.get_block_state(&above_pos);
    !state.is_solid() || should_maintain_farmland(world, block_pos)
}

fn is_water_nearby(world: &Arc<World>, block_pos: &BlockPos) -> bool {
    for dx in -4..=4 {
        for dy in 0..=1 {
            for dz in -4..=4 {
                let check_pos = block_pos.offset(Vector3 {
                    x: dx,
                    y: dy,
                    z: dz,
                });
                if world
                    .get_fluid(&check_pos)
                    .has_tag(&tag::Fluid::MINECRAFT_WATER)
                {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entity::{Entity, EntityBase, ai::test_support, passive::cow::CowEntity},
        plugin::{BoxFuture, EventPriority, EventRwHandler},
        server::Server,
    };
    use pumpkin_data::{dimension::Dimension, entity::EntityType, packet::CURRENT_MC_VERSION};
    use pumpkin_protocol::{
        MultiVersionJavaPacket,
        java::{
            client::play::{CKeepAlive, CPlayerPosition},
            packet_decoder::TCPNetworkDecoder,
        },
        ser::NetworkReadExt,
    };
    use pumpkin_util::PermissionLvl;
    use pumpkin_world::chunk::ChunkData;
    use std::sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    };

    struct Handler {
        cancel: AtomicBool,
        seen: Mutex<Vec<(i32, BlockPos, Arc<World>)>>,
    }

    impl EventRwHandler<FarmlandTrampleEvent> for Handler {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut FarmlandTrampleEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.seen
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((event.entity_id, event.block_pos, event.world.clone()));
                event.cancelled = self.cancel.load(Ordering::Relaxed);
            })
        }
    }

    async fn assert_relative_teleport_packet(
        player: &crate::entity::player::Player,
        peer: tokio::io::DuplexStream,
    ) -> Result<(), Box<dyn std::error::Error>> {
        const MARKER: i64 = 42;
        let client = player.client.java().ok_or("Expected Java client")?;
        let marker = client.serialize_packet(&CKeepAlive::new(MARKER))?;
        assert!(client.try_enqueue_packet_data_unobserved(marker));
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let packets = test_support::read_java_packets_through_marker(
            &mut decoder,
            CURRENT_MC_VERSION,
            MARKER,
        )
        .await?;
        let pos_id = CPlayerPosition::to_id(CURRENT_MC_VERSION);
        let packet = packets
            .iter()
            .rfind(|packet| packet.id == pos_id)
            .ok_or("Missing CPlayerPosition packet")?;
        let mut payload = packet.payload.as_ref();
        payload.get_var_int()?;
        let position = (
            payload.get_f64_be()?,
            payload.get_f64_be()?,
            payload.get_f64_be()?,
        );
        let delta = (
            payload.get_f64_be()?,
            payload.get_f64_be()?,
            payload.get_f64_be()?,
        );
        let yaw = payload.get_f32_be()?;
        let pitch = payload.get_f32_be()?;
        let relatives = payload.get_i32_be()?;
        assert_eq!(position, (0.0, 0.0625, 0.0));
        assert_eq!(delta, (0.0, 0.0, 0.0));
        assert_eq!((yaw, pitch), (0.0, 0.0));
        assert_eq!(relatives, 0x1ff);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn trample_event_can_preserve_farmland_for_players_and_mobs()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let (player, peer) = test_support::java_sound_recipient(&server, &world, "Trampler")?;
        player.permission_lvl.store(PermissionLvl::Four);
        let landing_pos = Vector3::new(8.5, 65.0, 8.5);
        player.get_entity().set_pos(landing_pos);
        let cow = CowEntity::new(Entity::new(world.clone(), landing_pos, &EntityType::COW));
        world.spawn_entity_non_save(cow.clone());
        let handler = Arc::new(Handler {
            cancel: AtomicBool::new(true),
            seen: Mutex::new(Vec::new()),
        });
        server
            .plugin_manager
            .register_blocking::<FarmlandTrampleEvent, _>(
                handler.clone(),
                EventPriority::Normal,
                None,
            );

        world.set_block_state(
            &pos,
            Block::FARMLAND.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let health_before = player.living_entity.health.load();
        for entity in [&*player as &dyn EntityBase, cow.as_ref()] {
            FarmlandBlock.on_landed_upon(OnLandedUponArgs {
                world: &world,
                block: &Block::FARMLAND,
                fall_distance: 4.0,
                entity,
            });
            assert_eq!(world.get_block(&pos), &Block::FARMLAND);
        }
        assert!(player.living_entity.health.load() < health_before);
        let seen =
            std::mem::take(&mut *handler.seen.lock().unwrap_or_else(PoisonError::into_inner));
        assert_eq!(seen.len(), 2);
        for ((id, block_pos, event_world), expected) in seen
            .into_iter()
            .zip([player.entity_id(), cow.get_entity().entity_id])
        {
            assert_eq!((id, block_pos), (expected, pos));
            assert!(Arc::ptr_eq(&world, &event_world));
        }

        handler.cancel.store(false, Ordering::Relaxed);
        cow.get_entity().set_pos(Vector3::new(8.5, 64.9375, 8.5));
        FarmlandBlock.on_landed_upon(OnLandedUponArgs {
            world: &world,
            block: &Block::FARMLAND,
            fall_distance: 2.0,
            entity: cow.as_ref(),
        });
        assert_eq!(world.get_block(&pos), &Block::DIRT);
        assert_eq!(cow.get_entity().pos.load().y, 65.0);

        world.set_block_state(
            &pos,
            Block::FARMLAND.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        player.get_entity().set_pos(Vector3::new(8.5, 64.9375, 8.5));
        FarmlandBlock.on_landed_upon(OnLandedUponArgs {
            world: &world,
            block: &Block::FARMLAND,
            fall_distance: 2.0,
            entity: &*player,
        });
        assert_eq!(world.get_block(&pos), &Block::DIRT);
        assert_eq!(player.get_entity().pos.load().y, 65.0);
        assert_relative_teleport_packet(&player, peer).await?;
        server.shutdown().await;
        Ok(())
    }
}
