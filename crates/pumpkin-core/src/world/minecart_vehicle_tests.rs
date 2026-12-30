use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use pumpkin_data::{
    Block, BlockId,
    block_properties::{
        PoweredRailLikeProperties, RailLikeProperties, RailShape, RailShapeStraight,
    },
    entity::EntityType,
    game_event::GameEvent,
    item_stack::ItemStack,
    packet::CURRENT_MC_VERSION,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::{
    codec::lp_vector_3d::LpVector3d,
    java::{client::play::CEntityVelocity, server::play::SPlayerInput},
    packet::MultiVersionJavaPacket,
    ser::NetworkReadExt,
};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
use pumpkin_world::{chunk::ChunkData, cylindrical_chunk_iterator::Cylindrical};

use crate::{
    block::{BlockBehaviour, BlockMetadata, OnEntityCollisionArgs, registry::BlockRegistry},
    entity::{Entity, EntityBase, passive::pig::PigEntity, vehicle::minecart::AbstractMinecart},
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        api::events::{
            entity::{
                entity_dismount::EntityDismountEvent, entity_mount::EntityMountEvent,
                entity_spawn::EntitySpawnEvent,
            },
            world::generic_game::GenericGameEvent,
        },
        server::packet::PacketSentEvent,
    },
    server::Server,
};

use super::World;
use super::entity_tracker::TrackedEntity;
use super::minecart_placement_tests::{
    cart_rail_click, placed_minecarts, timed_rail_placement_stack,
};
use super::vehicle_tests::java_writer_fence;
use super::vehicle_tests::{
    CENTER, TestResult, activate_origin_chunk, assert_mounted, java_rider, minecart_in_powder_snow,
    mount_pig, vehicle_world, verify_mount_capacity_after_callbacks,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_minecart_placement_awards_only_an_allowed_committed_use() -> TestResult {
    use pumpkin_data::{
        data_component_impl::{CanPlaceOnImpl, UseRemainderImpl},
        item::Item,
        statistic::StatisticCategory,
    };
    use pumpkin_nbt::tag::NbtTag;

    struct VetoCart(AtomicBool);
    impl EventRwHandler<EntitySpawnEvent> for VetoCart {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.cancelled = self.0.load(Ordering::Relaxed);
            })
        }
    }

    struct ObserveCartPlacement(Mutex<Vec<Vector3<f64>>>);
    impl EventRwHandler<GenericGameEvent> for ObserveCartPlacement {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key == GameEvent::EntityPlace.name() {
                    self.0
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(event.position);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    let client = player.client.java().ok_or("Java player")?;
    player.get_entity().set_pos(Vector3::new(8.5, 65.0, 6.5));
    player.gamemode.store(pumpkin_util::GameMode::Adventure);
    player
        .abilities
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .allow_modify_world = false;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::STONE.default_state.id);
    chunk.set_block_absolute_y(8, 65, 8, Block::RAIL.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let veto = Arc::new(VetoCart(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(veto.clone(), EventPriority::Normal, None);

    let observer = Arc::new(ObserveCartPlacement(Mutex::new(Vec::new())));
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(observer.clone(), EventPriority::Normal, None);
    let carts = || placed_minecarts(&world);
    let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::MINECART.id));
    let place = |position, sequence| {
        client.handle_use_item_on(&player, &cart_rail_click(position, sequence), &server)
    };
    let rail = BlockPos::new(8, 65, 8);
    let mut stack = ItemStack::new(1, &Item::MINECART);
    stack.set_data_component(UseRemainderImpl {
        remainder: Some(ItemStack::new(1, &Item::STICK)),
    });
    player.inventory().set_held_item(stack.clone());
    place(rail, 1)?;
    assert_eq!((carts(), uses()), (0, 0));
    assert_eq!(player.inventory().held_item().uid, stack.uid);

    let mut rails = NbtCompound::new();
    rails.put_string("blocks", "minecraft:rail".into());
    stack.set_data_component(CanPlaceOnImpl {
        predicate: NbtTag::Compound(rails),
    });
    player.inventory().set_held_item(stack.clone());
    veto.0.store(true, Ordering::Relaxed);
    place(rail, 2)?;
    assert_eq!((carts(), uses()), (0, 0));
    assert_eq!(player.inventory().held_item().uid, stack.uid);
    veto.0.store(false, Ordering::Relaxed);
    place(rail, 3)?;
    assert_eq!((carts(), uses()), (1, 1));
    assert_eq!(player.inventory().held_item().get_item(), &Item::STICK);
    assert_eq!(player.inventory().held_item().item_count, 1);
    assert_eq!(
        *observer.0.lock().unwrap_or_else(PoisonError::into_inner),
        [rail.to_centered_f64()]
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(
    clippy::too_many_lines,
    reason = "The Creative-slot codec and the two rail states share one Adventure player."
)]
async fn classic_minecart_adventure_permission_uses_rail_state_and_build_ability() -> TestResult {
    use pumpkin_data::{
        data_component_impl::CanPlaceOnImpl, item::Item, statistic::StatisticCategory,
    };
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    let client = player.client.java().ok_or("Java player")?;
    player.get_entity().set_pos(Vector3::new(8.5, 65.0, 6.5));
    player.gamemode.store(pumpkin_util::GameMode::Adventure);
    let set_may_build = |may_build| {
        player
            .abilities
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .allow_modify_world = may_build;
    };
    set_may_build(false);
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::STONE.default_state.id);
    let set_powered = |powered| {
        let mut props = PoweredRailLikeProperties::default(&Block::POWERED_RAIL);
        props.r#powered = powered;
        chunk.set_block_absolute_y(8, 65, 8, props.to_state_id(&Block::POWERED_RAIL));
    };
    set_powered(false);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());

    let restricted_cart = |power_predicate| {
        let mut state = NbtCompound::new();
        state.put("powered", power_predicate);
        let mut predicate = NbtCompound::new();
        predicate.put_string("blocks", "minecraft:powered_rail".into());
        predicate.put("state", NbtTag::Compound(state));
        let mut cart = ItemStack::new(1, &Item::MINECART);
        cart.set_data_component(CanPlaceOnImpl {
            predicate: NbtTag::Compound(predicate),
        });
        cart
    };
    let round_trip = |cart: ItemStack| -> Result<ItemStack, Box<dyn std::error::Error>> {
        let mut bytes = Vec::new();
        ItemStackSerializer::from(cart)
            .write_length_prefixed_with_version(&mut bytes, &CURRENT_MC_VERSION)?;
        let mut input = bytes.as_slice();
        let decoded = ItemStackSerializer::read_length_prefixed_optional(&mut input)?.to_stack();
        assert!(input.is_empty());
        Ok(decoded)
    };
    let mut exact = restricted_cart(NbtTag::String("true".into()));
    exact.set_data_component(pumpkin_data::data_component_impl::InteractAnimationImpl {
        animation_type: pumpkin_data::data_component_impl::SwingAnimationType::Stab,
        duration: 9,
    });
    let exact = round_trip(exact)?;
    assert_eq!(exact.get_item(), &Item::MINECART);
    assert_eq!(
        exact
            .get_data_component::<pumpkin_data::data_component_impl::InteractAnimationImpl>()
            .map(|animation| animation.animation_type),
        Some(pumpkin_data::data_component_impl::SwingAnimationType::Stab)
    );
    player.inventory().set_held_item(exact.clone());
    let rail = BlockPos::new(8, 65, 8);
    let place =
        |sequence| client.handle_use_item_on(&player, &cart_rail_click(rail, sequence), &server);
    let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::MINECART.id));

    place(1)?;
    assert_eq!((placed_minecarts(&world), uses()), (0, 0));
    assert_eq!(player.inventory().held_item().uid, exact.uid);
    set_powered(true);
    place(2)?;
    assert_eq!((placed_minecarts(&world), uses()), (1, 1));
    assert!(player.inventory().held_item().is_empty());

    set_powered(false);
    let mut bounds = NbtCompound::new();
    bounds.put_string("min", "true".into());
    let ranged = round_trip(restricted_cart(NbtTag::Compound(bounds)))?;
    player.inventory().set_held_item(ranged.clone());
    place(3)?;
    assert_eq!((placed_minecarts(&world), uses()), (1, 1));
    assert_eq!(player.inventory().held_item().uid, ranged.uid);
    set_powered(true);
    place(4)?;
    assert_eq!((placed_minecarts(&world), uses()), (2, 2));
    assert!(player.inventory().held_item().is_empty());

    set_may_build(true);
    set_powered(false);
    player
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::MINECART));
    place(5)?;
    assert_eq!((placed_minecarts(&world), uses()), (3, 3));
    assert!(player.inventory().held_item().is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(
    clippy::too_many_lines,
    reason = "The public item fixture varies the rail and cooldown around one source stack."
)]
async fn public_classic_minecart_use_rechecks_rail_and_cooldown_at_commit() -> TestResult {
    use crate::block::registry::BlockActionResult;
    use pumpkin_data::{BlockDirection, item::Item, statistic::StatisticCategory};

    const GROUP: &str = "minecraft:public_cart_test";

    struct RemoveRail {
        chunk: Arc<ChunkData>,
        active: AtomicBool,
        set_cooldown: AtomicBool,
        player: Arc<crate::entity::player::Player>,
    }
    impl EventRwHandler<EntitySpawnEvent> for RemoveRail {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.active.load(Ordering::Relaxed) {
                    self.chunk
                        .set_block_absolute_y(8, 65, 8, Block::AIR.default_state.id);
                }
                if self.set_cooldown.load(Ordering::Relaxed) {
                    self.player.start_cooldown(GROUP.to_owned(), 4);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    player.get_entity().set_pos(Vector3::new(8.5, 65.0, 6.5));
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::STONE.default_state.id);
    let restore_rail = || chunk.set_block_absolute_y(8, 65, 8, Block::RAIL.default_state.id);
    restore_rail();
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    let remove = Arc::new(RemoveRail {
        chunk: chunk.clone(),
        active: AtomicBool::new(true),
        set_cooldown: AtomicBool::new(false),
        player: player.clone(),
    });
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(remove.clone(), EventPriority::Normal, None);
    let mut supplied = timed_rail_placement_stack(GROUP);
    let uid = supplied.uid;
    let rail = BlockPos::new(8, 65, 8);
    let place = |stack: &mut ItemStack| {
        server.item_registry.use_on_block(
            stack,
            &player,
            rail,
            BlockDirection::Up,
            Vector3::new(0.5, 0.5, 0.5),
            &Block::RAIL,
            &server,
        )
    };
    let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::MINECART.id));
    assert!(matches!(place(&mut supplied), BlockActionResult::Fail));
    assert_eq!(world.get_block_state_id(&rail), Block::AIR.default_state.id);
    assert_eq!(placed_minecarts(&world), 0);
    assert_eq!(supplied.uid, uid);
    assert_eq!(supplied.item_count, 1);
    assert_eq!(uses(), 0);
    assert!(player.inventory().held_item().is_empty());

    remove.active.store(false, Ordering::Relaxed);
    restore_rail();
    remove.set_cooldown.store(true, Ordering::Relaxed);
    assert!(matches!(place(&mut supplied), BlockActionResult::Fail));
    assert_eq!(placed_minecarts(&world), 0);
    assert_eq!(supplied.uid, uid);
    assert_eq!(supplied.item_count, 1);
    assert_eq!(uses(), 0);
    assert!(player.is_on_cooldown(GROUP));
    player.tick_counter.store(4, Ordering::Relaxed);
    assert!(!player.is_on_cooldown(GROUP));

    remove.set_cooldown.store(false, Ordering::Relaxed);
    assert!(place(&mut supplied).consumes_action());
    assert!(player.is_on_cooldown(GROUP));
    assert_eq!(placed_minecarts(&world), 1);
    assert_eq!(uses(), 1);
    assert_eq!(supplied.get_item(), &Item::STICK);
    assert_eq!(supplied.item_count, 1);
    assert!(player.inventory().held_item().is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_minecart_speed_and_steps_use_the_rail_state() -> TestResult {
    struct ObserveRailStep(AtomicUsize);
    impl EventRwHandler<GenericGameEvent> for ObserveRailStep {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                if event.event_key == GameEvent::Step.name() {
                    self.0.fetch_add(1, Ordering::Relaxed);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let steps = Arc::new(ObserveRailStep(AtomicUsize::new(0)));
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(steps.clone(), EventPriority::Normal, None);
    let chunk = ChunkData::empty_sync(0, 0);
    let mut rail = RailLikeProperties::default(&Block::RAIL);
    rail.shape = RailShape::EastWest;
    for (z, material) in [(8, &Block::STONE), (11, &Block::SOUL_SAND)] {
        for x in 7..=14 {
            chunk.set_block_absolute_y(x, 63, z, material.default_state.id);
            chunk.set_block_absolute_y(x, 64, z, rail.to_state_id(&Block::RAIL));
        }
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    for z in [8.5, 11.5] {
        let cart = AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            Vector3::new(8.5, 64.0625, z),
            &EntityType::MINECART,
        ));
        let entity = cart.get_entity();
        entity.velocity.store(Vector3::new(0.2, 0.0, 0.0));
        let initial_steps = steps.0.load(Ordering::Relaxed);
        cart.tick(&cart, &server);
        assert!((entity.velocity.load().x - 0.192).abs() < 1.0e-12);
        let first_x = entity.pos.load().x;
        cart.tick(&cart, &server);
        assert!((entity.pos.load().x - first_x - 0.192).abs() < 1.0e-12);
        assert_eq!(steps.0.load(Ordering::Relaxed), initial_steps);
        // Java accumulates horizontal travel multiplied by 0.6. With the rail's
        // drag, the distance first exceeds one on the tenth move.
        for tick in 3..=10 {
            cart.tick(&cart, &server);
            assert_eq!(
                steps.0.load(Ordering::Relaxed),
                initial_steps + usize::from(tick == 10),
                "rail step emission on tick {tick}",
            );
        }
        assert!(!entity.on_ground.load(Ordering::Relaxed));
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn off_track_cart_rebounds_only_when_it_falls_faster_than_gravity() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::SLIME_BLOCK.default_state.id);
    chunk.set_block_absolute_y(10, 63, 8, Block::STONE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    for (x, height, speed, rebound) in [
        (8.5, 0.0, 0.0, 0.0),
        (8.5, 0.125, -0.2, 0.203_232_640_621_718_03),
        (10.5, 0.125, -0.2, 0.0),
    ] {
        let cart = AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            Vector3::new(x, 64.0 + height, 8.5),
            &EntityType::MINECART,
        ));
        let entity = cart.get_entity();
        entity.velocity.store(Vector3::new(0.0, speed, 0.0));
        cart.tick(&cart, &server);
        assert_eq!(entity.pos.load(), Vector3::new(x, 64.0, 8.5));
        assert!((entity.velocity.load().y - rebound).abs() < 1.0e-12);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_vehicle_contacts_push_stationary_carts_in_both_tick_orders() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for x in 7..=11 {
        chunk.set_block_absolute_y(x, 63, 8, Block::STONE.default_state.id);
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let left = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::MINECART,
    )));
    let right_start = CENTER.add_raw(1.0, 0.0, 0.0);
    let right = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        right_start,
        &EntityType::MINECART,
    )));
    world.spawn_entity(left.clone());
    world.spawn_entity(right.clone());
    assert!(
        !left
            .get_entity()
            .bounding_box
            .load()
            .intersects(&right.get_entity().bounding_box.load())
    );
    for order in [[&left, &right], [&right, &left]] {
        for (cart, start) in [(&left, CENTER), (&right, right_start)] {
            cart.get_entity().set_pos(start);
            cart.get_entity().velocity.store(Vector3::default());
            cart.get_entity().on_ground.store(true, Ordering::Relaxed);
        }
        for cart in order {
            cart.tick(cart.as_ref(), &server);
        }
        assert!(left.get_entity().velocity.load().x < 0.0);
        assert!(right.get_entity().velocity.load().x > 0.0);
    }
    world.level.shutdown().await;
    Ok(())
}

#[derive(Default)]
struct CartMotionTrace {
    collision_velocities: Option<[Vector3<f64>; 2]>,
    packets: Vec<(i32, Vector3<f64>)>,
}

struct ReplaceCartMotionOnPacket {
    first: Arc<AbstractMinecart>,
    other: Arc<AbstractMinecart>,
    destination: Vector3<f64>,
    replacement: Vector3<f64>,
    trace: Mutex<CartMotionTrace>,
}

impl ReplaceCartMotionOnPacket {
    fn packet_count(&self) -> usize {
        self.trace
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .packets
            .len()
    }

    async fn track_collision(
        &self,
        client: &crate::net::java::JavaClient,
        world: &World,
        first: &TrackedEntity,
        other: &TrackedEntity,
        mixed: bool,
    ) -> TestResult {
        first.send_changes(world);
        java_writer_fence(client).await?;
        assert_eq!(
            self.packet_count(),
            1,
            "the pushed cart did not publish its impulse"
        );
        if mixed {
            // The fixture flushed tick zero. The furnace must stay quiet until its next due tick.
            assert!(other.update_interval > 1);
            for _ in 1..other.update_interval {
                other.send_changes(world);
                java_writer_fence(client).await?;
                assert_eq!(
                    self.packet_count(),
                    1,
                    "the drag-only furnace published before its due tick"
                );
            }
        }
        other.send_changes(world);
        java_writer_fence(client).await
    }

    fn check_collision(
        &self,
        expected: [Vector3<f64>; 2],
        reverse: bool,
        packets_during_push: usize,
    ) -> TestResult {
        let other = self.other.get_entity();
        assert_eq!(other.pos.load(), self.destination);
        assert_eq!(
            other.velocity.load(),
            self.replacement,
            "collision resumed after the observer, reverse={reverse}"
        );
        assert_eq!(packets_during_push, 0, "tracking ran during the collision");

        let trace = self.trace.lock().unwrap_or_else(PoisonError::into_inner);
        let observed = trace
            .collision_velocities
            .ok_or("First cart velocity packet did not reach the observer")?;
        for (actual, expected) in observed.into_iter().zip(expected) {
            assert!(
                (actual - expected).length_squared() < 1.0e-24,
                "{actual:?} != {expected:?}"
            );
        }
        assert_eq!(trace.packets.len(), 2);
        let (published_id, published_motion) = trace.packets[1];
        assert_eq!(published_id, other.entity_id);
        assert!(
            (published_motion - self.replacement).length_squared() < 1.0e-8,
            "published {published_motion:?}"
        );
        Ok(())
    }
}

impl EventRwHandler<PacketSentEvent> for ReplaceCartMotionOnPacket {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.packet_id != CEntityVelocity::to_id(CURRENT_MC_VERSION) {
                return;
            }
            let first = self.first.get_entity();
            let other = self.other.get_entity();
            let mut data = event.payload.as_ref();
            let Ok(id) = data.get_var_int() else { return };
            if id.0 != first.entity_id && id.0 != other.entity_id {
                return;
            }
            let Ok(LpVector3d(velocity)) = LpVector3d::read(&mut data) else {
                return;
            };
            let mut trace = self.trace.lock().unwrap_or_else(PoisonError::into_inner);
            trace.packets.push((id.0, velocity));
            if id.0 != first.entity_id || trace.collision_velocities.is_some() {
                return;
            }
            trace.collision_velocities = Some([first.velocity.load(), other.velocity.load()]);
            drop(trace);
            other.velocity.store(self.replacement);
            self.other
                .teleport(self.destination, None, None, other.world.load_full());
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_cart_collision_preserves_an_observers_new_transport_in_both_orders() -> TestResult
{
    let impulse = f64::from(0.1f32) * 0.5;
    check_cart_collision_observer(
        &EntityType::MINECART,
        [
            Vector3::new(0.1125 - impulse, 0.125, -0.01875),
            Vector3::new(0.0375 + impulse, -0.25, -0.05625),
        ],
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn furnace_cart_collision_preserves_an_observers_new_transport_in_both_orders() -> TestResult
{
    let impulse = f64::from(0.1f32) * 0.5;
    check_cart_collision_observer(
        &EntityType::FURNACE_MINECART,
        [
            Vector3::new(0.2375, 0.125, 0.059375),
            Vector3::new(0.225 + impulse, -0.25, 0.0375),
        ],
    )
    .await
}

async fn assert_cart_velocity_received(
    client: &crate::net::java::JavaClient,
    peer: tokio::io::DuplexStream,
    cart_id: i32,
    replacement: Vector3<f64>,
) -> TestResult {
    use pumpkin_protocol::java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder};

    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let replacement_reached_peer = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut found = false;
        loop {
            let packet = decoder.get_raw_packet().await?;
            if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION)
                && packet.payload.as_ref().get_i64_be()? == 73
            {
                return Ok::<_, pumpkin_protocol::PacketDecodeError>(found);
            }
            if packet.id == CEntityVelocity::to_id(CURRENT_MC_VERSION) {
                let mut data = packet.payload.as_ref();
                if let Ok(id) = data.get_var_int()
                    && id.0 == cart_id
                    && let Ok(LpVector3d(velocity)) = LpVector3d::read(&mut data)
                    && (velocity - replacement).length_squared() < 1.0e-8
                {
                    found = true;
                }
            }
        }
    })
    .await??;
    assert!(replacement_reached_peer);

    Ok(())
}

async fn check_cart_collision_observer(
    left_type: &'static EntityType,
    expected: [Vector3<f64>; 2],
) -> TestResult {
    let mixed = left_type == &EntityType::FURNACE_MINECART;
    for reverse in [false, true] {
        let directory = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&directory).await?;
        let chunk = Vector2::new(0, 0);
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(0, 0));
        let (watcher, peer) = java_rider(&server, &world, "Notch")?;
        let client = watcher.client.java().ok_or("Missing Java watcher")?;
        client.player.store(Arc::new(Some(watcher.clone())));
        watcher.get_entity().set_pos(CENTER.add_raw(0.0, 0.0, 3.0));
        watcher.watched_section.store(Cylindrical::new(
            chunk,
            std::num::NonZeroU8::new(4).ok_or("Zero view distance")?,
        ));
        watcher
            .chunk_sender
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .mark_sent_out_of_band(chunk);

        let left = Arc::new(AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            CENTER,
            left_type,
        )));
        let right = Arc::new(AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            CENTER.add_raw(0.875, 0.0, 0.0),
            &EntityType::MINECART,
        )));
        assert!(world.spawn_entity(left.clone()));
        assert!(world.spawn_entity(right.clone()));
        // The ordinary cart receives the only impulse in a mixed collision.
        let (first, other, expected) = if reverse || mixed {
            (&right, &left, [expected[1], expected[0]])
        } else {
            (&left, &right, expected)
        };
        let tracking = |cart: &AbstractMinecart| {
            world
                .entity_tracker
                .get_tracked_entity(cart.get_entity().entity_id)
                .ok_or("Cart is not tracked")
        };
        let first_tracking = tracking(first)?;
        let other_tracking = tracking(other)?;
        assert!(first_tracking.is_seen_by(&watcher.gameprofile.id));
        assert!(other_tracking.is_seen_by(&watcher.gameprofile.id));
        if mixed {
            first_tracking.send_changes(&world);
            other_tracking.send_changes(&world);
        }
        left.get_entity()
            .velocity
            .store(Vector3::new(0.25, 0.125, 0.0625));
        right
            .get_entity()
            .velocity
            .store(Vector3::new(-0.125, -0.25, -0.125));

        java_writer_fence(client).await?;
        let observer = Arc::new(ReplaceCartMotionOnPacket {
            first: first.clone(),
            other: other.clone(),
            destination: CENTER.add_raw(0.0, 2.0, 1.0),
            replacement: Vector3::new(0.5, 0.25, -0.75),
            trace: Mutex::default(),
        });
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
        let (receiver, contact) = if reverse {
            (&right, &left)
        } else {
            (&left, &right)
        };
        receiver.push(contact.as_ref());
        java_writer_fence(client).await?;
        let packets_during_push = observer.packet_count();
        observer
            .track_collision(client, &world, &first_tracking, &other_tracking, mixed)
            .await?;

        client.player.store(Arc::new(None));
        observer.check_collision(expected, reverse, packets_during_push)?;
        assert_cart_velocity_received(
            client,
            peer,
            other.get_entity().entity_id,
            observer.replacement,
        )
        .await?;
        if mixed {
            check_furnace_impulse(&left, receiver, contact, observer.replacement);
        }
        world.level.shutdown().await;
    }
    Ok(())
}

fn check_furnace_impulse(
    left: &AbstractMinecart,
    receiver: &AbstractMinecart,
    contact: &AbstractMinecart,
    replacement: Vector3<f64>,
) {
    let furnace = left.get_entity();
    assert!(!furnace.velocity_dirty.load(Ordering::SeqCst));
    furnace.set_pos(CENTER);
    furnace.velocity_dirty.store(true, Ordering::SeqCst);
    receiver.push(contact);
    assert_eq!(
        furnace.velocity.load(),
        replacement.multiply(0.95, 1.0, 0.95)
    );
    assert!(furnace.velocity_dirty.load(Ordering::SeqCst));
}

#[derive(Debug, PartialEq, Eq)]
enum ActivatorStep {
    Destination {
        occupied: bool,
    },
    Dismount {
        rider: i32,
        flipped: bool,
    },
    Pickup {
        rider: i32,
        occupied: bool,
        flipped: bool,
    },
}

struct ObserveActivatorContact(Arc<Mutex<Vec<ActivatorStep>>>);

impl BlockMetadata for ObserveActivatorContact {
    fn ids() -> Box<[BlockId]> {
        [Block::ACTIVATOR_RAIL.id].into()
    }
}

impl BlockBehaviour for ObserveActivatorContact {
    fn on_entity_collision(&self, args: OnEntityCollisionArgs<'_>) {
        // The cart straddles two rails. Observe the destination block once per pass.
        if *args.position == BlockPos::new(9, 64, 8) {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).push(
                ActivatorStep::Destination {
                    occupied: args.entity.is_vehicle(),
                },
            );
        }
    }
}

struct ObserveActivatorAttachment {
    cart: Arc<AbstractMinecart>,
    trace: Arc<Mutex<Vec<ActivatorStep>>>,
}

impl ObserveActivatorAttachment {
    fn flipped(&self) -> bool {
        let mut saved = NbtCompound::new();
        self.cart.write_custom_nbt(&mut saved);
        saved.get_bool("FlippedRotation").unwrap_or_default()
    }
}

impl EventRwHandler<EntityDismountEvent> for ObserveActivatorAttachment {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntityDismountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.dismounted_id == self.cart.get_entity().entity_id {
                self.trace
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(ActivatorStep::Dismount {
                        rider: event.entity_id,
                        flipped: self.flipped(),
                    });
            }
        })
    }
}

impl EventRwHandler<EntityMountEvent> for ObserveActivatorAttachment {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntityMountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.mount_id == self.cart.get_entity().entity_id {
                self.trace
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(ActivatorStep::Pickup {
                        rider: event.entity_id,
                        occupied: self.cart.is_vehicle(),
                        flipped: self.flipped(),
                    });
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn moving_vehicle_activator_ejects_before_cart_pickup() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (server, base_world) = vehicle_world(&directory).await?;
    let trace = Arc::new(Mutex::new(Vec::new()));
    let mut registry = BlockRegistry::default();
    registry.register(ObserveActivatorContact(trace.clone()));
    let world = Arc::new(World::load(
        base_world.level.clone(),
        base_world.level_info.clone(),
        base_world.dimension.clone(),
        Arc::new(registry),
        Arc::downgrade(&server),
    ));
    let chunk = ChunkData::empty_sync(0, 0);
    for x in 8..=10 {
        for z in 7..=9 {
            chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
        }
    }
    let mut rail = PoweredRailLikeProperties::default(&Block::ACTIVATOR_RAIL);
    rail.powered = true;
    rail.shape = RailShapeStraight::EastWest;
    chunk.set_block_absolute_y(8, 64, 8, rail.to_state_id(&Block::ACTIVATOR_RAIL));
    chunk.set_block_absolute_y(9, 64, 8, rail.to_state_id(&Block::ACTIVATOR_RAIL));
    let chunk_pos = Vector2::new(0, 0);
    world.level.loaded_chunks.insert(chunk_pos, chunk);
    *world
        .active_chunks
        .write()
        .unwrap_or_else(PoisonError::into_inner) = Arc::new(std::iter::once(chunk_pos).collect());

    let start = Vector3::new(8.88, 64.0625, 8.5);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        start,
        &EntityType::MINECART,
    )));
    world.spawn_entity(cart.clone());
    let original = mount_pig(&world, &(cart.clone() as Arc<dyn EntityBase>));
    let nearby = PigEntity::new(Entity::new(
        world.clone(),
        Vector3::new(9.48, 64.0, 9.58),
        &EntityType::PIG,
    ));
    world.spawn_entity(nearby.clone());
    assert!(!nearby.is_passenger());
    let cart_entity = cart.get_entity();
    let attachment = Arc::new(ObserveActivatorAttachment {
        cart: cart.clone(),
        trace: trace.clone(),
    });
    server
        .plugin_manager
        .register_blocking::<EntityDismountEvent, _>(
            attachment.clone(),
            EventPriority::Normal,
            None,
        );
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(attachment, EventPriority::Normal, None);
    // The cart starts facing west and rolls east. Its motion direction flips after activation.
    cart_entity.set_rotation(0.0, 0.0);
    cart_entity.velocity.store(Vector3::new(0.32, 0.0, 0.0));
    crate::entity::ride_tick_riders(cart.as_ref());

    cart.tick(cart.as_ref(), &server);
    assert!(cart_entity.pos.load().x >= 9.0);
    assert!(!cart_entity.has_passenger(original.get_entity().entity_id));
    assert!(!original.is_passenger());
    assert_eq!(
        original.get_entity().pos.load(),
        Vector3::new(9.5, 64.0, 7.5)
    );
    assert_mounted(cart_entity, nearby.get_entity());
    assert_eq!(
        trace
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_slice(),
        [
            ActivatorStep::Destination { occupied: true },
            ActivatorStep::Dismount {
                rider: original.get_entity().entity_id,
                flipped: false
            },
            ActivatorStep::Destination { occupied: false },
            ActivatorStep::Pickup {
                rider: nearby.get_entity().entity_id,
                occupied: false,
                flipped: true
            },
        ]
    );

    crate::entity::ride_tick_riders(cart.as_ref());
    cart.tick(cart.as_ref(), &server);
    assert!(!cart_entity.has_passengers());
    assert!(!nearby.is_passenger());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn powered_activator_ejects_last_rider_first_and_keeps_replacement_attachment() -> TestResult
{
    struct EjectionObserver {
        cart: Arc<AbstractMinecart>,
        first: Arc<PigEntity>,
        second_id: i32,
        reattach: bool,
        order: Mutex<Vec<i32>>,
    }

    impl EventRwHandler<EntityDismountEvent> for EjectionObserver {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityDismountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let cart = self.cart.get_entity();
                if event.dismounted_id != cart.entity_id {
                    return;
                }
                self.order
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(event.entity_id);
                if self.reattach && event.entity_id == self.second_id {
                    cart.remove_passenger_on_disconnect(self.first.get_entity().entity_id);
                    cart.add_passenger_silently(self.cart.clone(), self.first.clone());
                }
            })
        }
    }

    for reattach in [false, true] {
        let directory = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&directory).await?;
        let chunk = ChunkData::empty_sync(0, 0);
        chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
        let mut rail = PoweredRailLikeProperties::default(&Block::ACTIVATOR_RAIL);
        rail.powered = true;
        rail.shape = RailShapeStraight::EastWest;
        chunk.set_block_absolute_y(8, 64, 8, rail.to_state_id(&Block::ACTIVATOR_RAIL));
        world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
        let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::MINECART,
        )));
        world.spawn_entity(cart.clone());
        let entity = cart.get_entity();
        let first = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        let second = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        entity.add_passenger_silently(cart.clone(), first.clone());
        entity.add_passenger_silently(cart.clone(), second.clone());
        assert_mounted(entity, first.get_entity());
        assert_mounted(entity, second.get_entity());
        let original = first.get_entity().riding_revision();
        let observer = Arc::new(EjectionObserver {
            cart: cart.clone(),
            first: first.clone(),
            second_id: second.get_entity().entity_id,
            reattach,
            order: Mutex::new(Vec::new()),
        });
        server
            .plugin_manager
            .register_blocking::<EntityDismountEvent, _>(
                observer.clone(),
                EventPriority::Normal,
                None,
            );

        cart.tick(cart.as_ref(), &server);
        let mut expected = vec![second.get_entity().entity_id];
        if reattach {
            assert_mounted(entity, first.get_entity());
        } else {
            expected.push(first.get_entity().entity_id);
            assert!(!first.is_passenger());
            assert!(!entity.has_passengers());
        }
        assert_ne!(first.get_entity().riding_revision(), original);
        assert!(!second.is_passenger());
        assert_eq!(
            *observer
                .order
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            expected
        );
        world.level.shutdown().await;
    }
    Ok(())
}

struct MountEffects {
    cart: Arc<AbstractMinecart>,
    destination: Vector3<f64>,
    veto: AtomicBool,
    mounts: AtomicUsize,
}

impl EventRwHandler<EntityMountEvent> for MountEffects {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntityMountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async { event.cancelled = self.veto.load(Ordering::Relaxed) })
    }
}

impl EventRwHandler<GenericGameEvent> for MountEffects {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut GenericGameEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {
            if event.event_key == GameEvent::EntityMount.name() {
                let cart = self.cart.get_entity();
                assert_eq!(event.position, cart.pos.load());
                self.mounts.fetch_add(1, Ordering::Relaxed);
                self.cart
                    .teleport(self.destination, None, None, cart.world.load_full());
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fast_minecart_pickup_runs_mount_effects_only_on_success() -> TestResult {
    use crate::entity::{decoration::leash_knot::LeashKnotEntity, item::ItemEntity};
    use pumpkin_data::{entity::EntityPose, item::Item};

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::MINECART,
    )));
    let pig = PigEntity::new(Entity::new(
        world.clone(),
        CENTER.add_raw(0.25, 0.0, 0.0),
        &EntityType::PIG,
    ));
    let holder: Arc<dyn EntityBase> = Arc::new(LeashKnotEntity::new(Entity::new(
        world.clone(),
        CENTER.add_raw(4.0, 0.0, 0.0),
        &EntityType::LEASH_KNOT,
    )));
    world.spawn_entity(cart.clone());
    world.spawn_entity(pig.clone());
    world.spawn_entity(holder.clone());
    let passenger = pig.get_entity();
    passenger.set_pose(EntityPose::Crouching);
    passenger.attach_leash(&holder);
    let destination = CENTER.add_raw(2.0, 0.0, 0.0);
    let effects = Arc::new(MountEffects {
        cart: cart.clone(),
        destination,
        veto: AtomicBool::new(true),
        mounts: AtomicUsize::new(0),
    });
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(effects.clone(), EventPriority::Normal, None);
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(effects.clone(), EventPriority::Normal, None);
    let cart_entity = cart.get_entity();
    cart_entity.set_has_no_gravity(true);
    let advance = || {
        cart_entity.set_pos(CENTER);
        cart_entity.velocity.store(Vector3::new(0.2, 0.0, 0.0));
        cart.tick(cart.as_ref(), &server);
        assert!(cart_entity.velocity.load().x > 0.1);
    };
    let dropped_leads = || {
        world
            .entities
            .load()
            .iter()
            .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
            .filter(|item| {
                item.get_item_stack()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get_item()
                    == &Item::LEAD
            })
            .count()
    };

    advance();
    assert!(!cart.is_vehicle());
    assert!(!pig.is_passenger());
    assert_eq!(passenger.pose.load(), EntityPose::Crouching);
    assert!(passenger.is_leashed());
    assert_eq!(dropped_leads(), 0);
    assert_eq!(effects.mounts.load(Ordering::Relaxed), 0);

    effects.veto.store(false, Ordering::Relaxed);
    advance();
    assert_mounted(cart_entity, passenger);
    assert_eq!(cart_entity.pos.load(), destination);
    assert_eq!(passenger.pose.load(), EntityPose::Standing);
    assert!(!passenger.is_leashed());
    assert_eq!(dropped_leads(), 1);
    assert_eq!(effects.mounts.load(Ordering::Relaxed), 1);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_minecart_does_not_push_a_contact_moved_by_first_mount_callback() -> TestResult {
    struct MoveSecondContact {
        first: i32,
        second: Arc<PigEntity>,
        destination: Vector3<f64>,
    }

    impl EventRwHandler<EntityMountEvent> for MoveSecondContact {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntityMountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_id == self.first {
                    let second = self.second.get_entity();
                    second.teleport(self.destination, None, None, &second.world.load());
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::MINECART,
    )));
    let pigs = [0.25, 0.4, 0.55].map(|offset| {
        PigEntity::new(Entity::new(
            world.clone(),
            CENTER.add_raw(offset, 0.0, 0.0),
            &EntityType::PIG,
        ))
    });
    assert!(world.spawn_entity(cart.clone()));
    let [first, second, third] = &pigs;
    for pig in &pigs {
        assert!(world.spawn_entity(pig.clone()));
        assert!(
            cart.get_entity()
                .bounding_box
                .load()
                .intersects(&pig.get_entity().bounding_box.load())
        );
        assert_eq!(pig.get_entity().velocity.load(), Vector3::default());
    }
    let destination = CENTER.add_raw(2.0, 0.0, 0.0);
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(
            Arc::new(MoveSecondContact {
                first: first.get_entity().entity_id,
                second: second.clone(),
                destination,
            }),
            EventPriority::Normal,
            None,
        );

    cart.get_entity().set_has_no_gravity(true);
    cart.get_entity()
        .velocity
        .store(Vector3::new(0.2, 0.0, 0.0));
    cart.tick(cart.as_ref(), &server);
    assert_mounted(cart.get_entity(), first.get_entity());
    assert_eq!(second.get_entity().pos.load(), destination);
    assert_eq!(second.get_entity().velocity.load(), Vector3::default());
    assert_ne!(third.get_entity().velocity.load(), Vector3::default());
    world.level.shutdown().await;
    Ok(())
}

struct VetoShulkerMount {
    shulker: Arc<crate::entity::mob::shulker::ShulkerEntity>,
    saw_reset_face: Arc<AtomicBool>,
}

impl EventRwHandler<EntityMountEvent> for VetoShulkerMount {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityMountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_id == self.shulker.get_entity().entity_id {
                self.saw_reset_face.store(
                    self.shulker.get_attach_face() == pumpkin_data::BlockDirection::Down,
                    Ordering::Relaxed,
                );
                event.cancelled = true;
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_minecart_resets_the_shulker_face_before_mount_rejection() -> TestResult {
    use crate::entity::mob::shulker::ShulkerEntity;
    use pumpkin_data::BlockDirection;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    for (position, cooldown) in [(CENTER, 10), (CENTER.add_raw(4.0, 0.0, 0.0), 0)] {
        let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            position,
            &EntityType::MINECART,
        )));
        let shulker = ShulkerEntity::new(Entity::new(
            world.clone(),
            position.add_raw(0.25, 0.0, 0.85),
            &EntityType::SHULKER,
        ));
        assert!(world.spawn_entity(cart.clone()));
        assert!(world.spawn_entity(shulker.clone()));
        shulker.set_attach_face(BlockDirection::East);
        shulker
            .get_entity()
            .riding_cooldown
            .store(cooldown, Ordering::Relaxed);
        assert_eq!(shulker.get_attach_face(), BlockDirection::East);

        let saw_reset_face = Arc::new(AtomicBool::new(false));
        if cooldown == 0 {
            server
                .plugin_manager
                .register_blocking::<EntityMountEvent, _>(
                    Arc::new(VetoShulkerMount {
                        shulker: shulker.clone(),
                        saw_reset_face: saw_reset_face.clone(),
                    }),
                    EventPriority::Normal,
                    None,
                );
        }
        cart.get_entity().set_has_no_gravity(true);
        cart.get_entity()
            .velocity
            .store(Vector3::new(0.2, 0.0, 0.0));
        cart.tick(cart.as_ref(), &server);
        assert!(!shulker.is_passenger());
        assert!(!cart.is_vehicle());
        if cooldown == 0 {
            assert!(saw_reset_face.load(Ordering::Relaxed));
        }
        assert_eq!(shulker.get_attach_face(), BlockDirection::Down);
    }
    world.level.shutdown().await;
    Ok(())
}

struct VetoAndChangeTeam {
    world: Arc<World>,
    first: i32,
    cart: String,
}

impl EventRwHandler<EntityMountEvent> for VetoAndChangeTeam {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntityMountEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_id == self.first {
                event.cancelled = true;
                self.world
                    .scoreboard
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove_player_from_team(&self.world, "pickup", &self.cart);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn experimental_minecart_reads_the_new_team_before_trying_another_passenger() -> TestResult {
    use crate::world::scoreboard::{CollisionRule, NameTagVisibility, Team};
    use pumpkin_util::text::{TextComponent, color::NamedColor};
    use pumpkin_world::world_info::feature_flags::MINECART_IMPROVEMENTS;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    server.level_info.rcu(|current| {
        let mut next = (**current).clone();
        next.enabled_features.push(MINECART_IMPROVEMENTS.to_owned());
        next
    });
    activate_origin_chunk(&world);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::MINECART,
    )));
    let [first, second] = [0.25, 0.4].map(|offset| {
        PigEntity::new(Entity::new(
            world.clone(),
            CENTER.add_raw(offset, 0.0, 0.0),
            &EntityType::PIG,
        ))
    });
    assert!(cart.uses_experimental_movement());
    assert!(world.spawn_entity(cart.clone()));
    assert!(world.spawn_entity(first.clone()));
    assert!(world.spawn_entity(second.clone()));
    let team = Team {
        name: "pickup".into(),
        display_name: TextComponent::text("Pickup"),
        options: 0,
        nametag_visibility: NameTagVisibility::Always,
        death_message_visibility: NameTagVisibility::Always,
        collision_rule: CollisionRule::PushOtherTeams,
        color: Some(NamedColor::White),
        player_prefix: TextComponent::empty(),
        player_suffix: TextComponent::empty(),
        players: vec![first.get_scoreboard_name(), cart.get_scoreboard_name()],
    };
    world
        .scoreboard
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .add_team(&world, team);
    assert!(!crate::entity::living::is_allowed_by_team_rules(
        cart.get_team().as_ref(),
        second.get_team().as_ref()
    ));
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(
            Arc::new(VetoAndChangeTeam {
                world: world.clone(),
                first: first.get_entity().entity_id,
                cart: cart.get_scoreboard_name(),
            }),
            EventPriority::Normal,
            None,
        );

    cart.get_entity().set_has_no_gravity(true);
    cart.get_entity()
        .velocity
        .store(Vector3::new(0.2, 0.0, 0.0));
    cart.tick(cart.as_ref(), &server);
    assert!(cart.get_team().is_none());
    assert!(!first.get_entity().has_vehicle());
    assert_mounted(cart.get_entity(), second.get_entity());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn minecart_pickup_respects_the_collision_disabled_team() -> TestResult {
    use crate::world::scoreboard::{CollisionRule, NameTagVisibility, Team};
    use pumpkin_util::text::{TextComponent, color::NamedColor};

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::MINECART,
    )));
    let pig = PigEntity::new(Entity::new(
        world.clone(),
        CENTER.add_raw(0.25, 0.0, 0.0),
        &EntityType::PIG,
    ));
    world.spawn_entity(cart.clone());
    world.spawn_entity(pig.clone());
    let mut team = Team {
        name: "no_pickup".into(),
        display_name: TextComponent::text("No pickup"),
        options: 0,
        nametag_visibility: NameTagVisibility::Always,
        death_message_visibility: NameTagVisibility::Always,
        collision_rule: CollisionRule::Never,
        color: Some(NamedColor::White),
        player_prefix: TextComponent::empty(),
        player_suffix: TextComponent::empty(),
        players: vec![pig.get_scoreboard_name()],
    };
    world
        .scoreboard
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .add_team(&world, team.clone());
    let entity = cart.get_entity();
    entity.set_has_no_gravity(true);
    let tick = || {
        entity.set_pos(CENTER);
        entity.velocity.store(Vector3::new(0.2, 0.0, 0.0));
        cart.tick(cart.as_ref(), &server);
        assert!(entity.pos.load().x > CENTER.x);
    };

    tick();
    assert!(!cart.is_vehicle());
    assert!(!pig.is_passenger());
    team.collision_rule = CollisionRule::Always;
    world
        .scoreboard
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .update_team(&world, team);
    tick();
    assert_mounted(entity, pig.get_entity());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_minecart_below_the_pickup_speed_leaves_mobs_unmounted() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for x in 8..=9 {
        chunk.set_block_absolute_y(x, 63, 8, Block::STONE.default_state.id);
    }
    let chunk_pos = Vector2::new(0, 0);
    world.level.loaded_chunks.insert(chunk_pos, chunk);
    *world
        .active_chunks
        .write()
        .unwrap_or_else(PoisonError::into_inner) = Arc::new(std::iter::once(chunk_pos).collect());
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::MINECART,
    )));
    let pig = PigEntity::new(Entity::new(
        world.clone(),
        CENTER.add_raw(0.6, 0.0, 0.0),
        &EntityType::PIG,
    ));
    world.spawn_entity(cart.clone());
    world.spawn_entity(pig.clone());
    let cart_entity = cart.get_entity();
    cart_entity.on_ground.store(true, Ordering::Relaxed);
    cart.tick(cart.as_ref(), &server);
    assert!(!cart_entity.has_passengers());
    assert!(!pig.get_entity().has_vehicle());

    cart_entity.velocity.store(Vector3::new(0.02, 0.0, 0.0));
    cart.tick(cart.as_ref(), &server);
    assert!(cart_entity.pos.load().x > CENTER.x);
    assert!(!cart_entity.has_passengers());
    assert!(!pig.get_entity().has_vehicle());

    cart_entity.set_pos(CENTER);
    cart_entity.velocity.store(Vector3::new(0.2, 0.0, 0.0));
    cart.tick(cart.as_ref(), &server);
    assert_mounted(cart_entity, pig.get_entity());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tnt_vehicle_impact_uses_speed_after_wall_clipping() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    chunk.set_block_absolute_y(9, 64, 8, Block::STONE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::TNT_MINECART,
    )));
    world.spawn_entity(cart.clone());
    let base = cart.get_entity();
    assert!(world.level_info.load().game_rules.tnt_explodes);
    base.on_ground.store(true, Ordering::Relaxed);
    base.velocity.store(Vector3::new(0.2, 0.0, 0.0));
    cart.tick(cart.as_ref(), &server);
    assert!(base.horizontal_collision.load(Ordering::Relaxed));
    assert!(
        !base.is_removed(),
        "the clipped X velocity cannot detonate the cart"
    );

    base.set_pos(CENTER);
    base.on_ground.store(true, Ordering::Relaxed);
    base.velocity.store(Vector3::new(0.2, 0.0, 0.3));
    cart.tick(cart.as_ref(), &server);
    assert!(base.horizontal_collision.load(Ordering::Relaxed));
    assert!(
        base.is_removed(),
        "the remaining Z velocity can detonate the cart"
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn minecart_vehicle_destination_effect_activates_a_detector_rail() -> TestResult {
    use pumpkin_data::block_properties::DetectorRailProperties;
    use pumpkin_util::math::position::BlockPos;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    chunk.set_block_absolute_y(8, 64, 8, Block::DETECTOR_RAIL.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let detector = BlockPos::new(8, 64, 8);
    let powered =
        || DetectorRailProperties::from_state_id(world.get_block_state(&detector).id).powered;
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::MINECART,
    )));
    world.spawn_entity(cart.clone());
    assert!(!powered());
    cart.tick(cart.as_ref(), &server);
    assert!(powered());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_minecart_applies_both_vehicle_contact_passes() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let cart = minecart_in_powder_snow(&world);

    for expected in [7, 9] {
        cart.tick(cart.as_ref(), &server);
        assert_eq!(cart.get_entity().get_frozen_ticks(), expected);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn minecart_dismount_uses_the_next_open_exit() -> TestResult {
    use crate::entity::{ai::test_support::world, passive::snow_golem::SnowGolemEntity};

    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    let chunk = pumpkin_world::chunk::ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    for x in 6..=10 {
        for z in 6..=10 {
            chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
        }
    }

    let center = Vector3::new(8.5, 64.0, 8.5);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        center,
        &EntityType::MINECART,
    )));
    cart.get_entity().set_rotation(180.0, 0.0);
    let rider = SnowGolemEntity::new(Entity::new(world.clone(), center, &EntityType::SNOW_GOLEM));
    chunk.set_block_absolute_y(8, 64, 9, Block::STONE.default_state.id);
    chunk.set_block_absolute_y(8, 65, 9, Block::STONE.default_state.id);
    cart.get_entity().add_passenger(cart.clone(), rider.clone());
    assert!(rider.get_entity().has_vehicle());
    cart.get_entity()
        .remove_passenger(rider.get_entity().entity_id);
    assert!(!rider.get_entity().has_vehicle());
    assert_eq!(rider.get_entity().pos.load(), Vector3::new(8.5, 64.0, 7.5));

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_powered_rail_caps_displacement_before_the_airborne_tick() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    let mut rail = PoweredRailLikeProperties::default(&Block::POWERED_RAIL);
    rail.shape = RailShapeStraight::EastWest;
    rail.powered = true;
    chunk.set_block_absolute_y(8, 64, 8, rail.to_state_id(&Block::POWERED_RAIL));
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());

    let start = Vector3::new(8.25, 64.0625, 8.5);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        start,
        &EntityType::MINECART,
    )));
    world.spawn_entity(cart.clone());
    let entity = cart.get_entity();
    entity.velocity.store(Vector3::new(0.9, 0.0, 0.0));
    cart.tick(cart.as_ref(), &server);
    assert_eq!(entity.pos.load(), Vector3::new(8.65, 64.0625, 8.5));
    assert!((entity.velocity.load().x - 0.924).abs() < 1.0e-12);

    cart.tick(cart.as_ref(), &server);
    let edge = entity.pos.load();
    assert!((edge.x - 9.05).abs() < 1.0e-12);
    assert_eq!(edge.y, 64.0);
    assert!(entity.velocity.load().x > 0.9);

    chunk.set_block_absolute_y(8, 63, 8, Block::AIR.default_state.id);
    cart.tick(cart.as_ref(), &server);
    let air_step = entity.pos.load() - edge;
    assert!((air_step.x - 0.4).abs() < 1.0e-12);
    assert!((air_step.y + 0.04).abs() < 1.0e-12);
    assert!((entity.velocity.load().x - 0.4 * f64::from(0.95f32)).abs() < 1.0e-12);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn off_track_cart_does_not_creep_when_vertical_clipping_leaves_tiny_motion() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::MINECART,
    )));
    world.spawn_entity(cart.clone());
    let entity = cart.get_entity();

    for (speed, displacement) in [(0.0004, 0.0), (0.0008, 0.0004)] {
        entity.set_pos(CENTER);
        entity.on_ground.store(true, Ordering::Relaxed);
        entity.velocity.store(Vector3::new(speed, 0.0, 0.0));
        cart.tick(cart.as_ref(), &server);
        assert!(entity.on_ground.load(Ordering::Relaxed));
        assert_eq!(entity.pos.load(), CENTER.add_raw(displacement, 0.0, 0.0));
    }

    chunk.set_block_absolute_y(8, 63, 8, Block::AIR.default_state.id);
    entity.set_pos(CENTER);
    entity.set_has_no_gravity(true);
    entity.velocity.store(Vector3::new(0.0004, 0.0, 0.0));
    cart.tick(cart.as_ref(), &server);
    assert_eq!(entity.pos.load(), CENTER.add_raw(0.0002, 0.0, 0.0));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_cart_climbs_and_starts_downhill_from_rest() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    chunk.set_block_absolute_y(9, 64, 8, Block::STONE.default_state.id);
    let mut rail = RailLikeProperties::default(&Block::RAIL);
    rail.shape = RailShape::AscendingEast;
    chunk.set_block_absolute_y(8, 64, 8, rail.to_state_id(&Block::RAIL));
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);

    let start = Vector3::new(8.5, 64.5625, 8.5);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        start,
        &EntityType::MINECART,
    )));
    world.spawn_entity(cart.clone());
    let entity = cart.get_entity();
    entity.velocity.store(Vector3::new(0.1, 0.0, 0.0));
    cart.tick(cart.as_ref(), &server);
    let displacement = entity.pos.load() - start;
    assert!((displacement.x - 0.0921875).abs() < 1.0e-12);
    assert!((displacement.y - 0.0921875).abs() < 1.0e-12);
    assert!((entity.velocity.load().x - 0.083890625).abs() < 1.0e-12);

    entity.set_pos(start);
    entity.velocity.store(Vector3::default());
    cart.tick(cart.as_ref(), &server);
    assert_eq!(
        entity.pos.load(),
        start.add_raw(-0.0078125, -0.0078125, 0.0)
    );
    assert!((entity.velocity.load().x + 0.007890625).abs() < 1.0e-12);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_force_mounted_after_a_pig_can_start_the_classic_cart() -> TestResult {
    use super::boat_vehicle_tests::read_vehicle_passenger_updates;
    use crate::command::CommandSender;
    use pumpkin_protocol::java::client::play::CKeepAlive;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    let mut rail = RailLikeProperties::default(&Block::RAIL);
    rail.shape = RailShape::NorthSouth;
    chunk.set_block_absolute_y(8, 64, 8, rail.to_state_id(&Block::RAIL));
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let start = CENTER.add_raw(0.0, 0.0625, 0.0);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        start,
        &EntityType::MINECART,
    )));
    world.spawn_entity(cart.clone());
    let pig = mount_pig(&world, &(cart.clone() as Arc<dyn EntityBase>));
    let (rider, mut peer) = java_rider(&server, &world, "Notch")?;
    rider.get_entity().set_pos(start);
    let cart_id = cart.get_entity().entity_id;
    let pig_id = pig.get_entity().entity_id;
    for id in [cart_id, pig_id] {
        world
            .entity_tracker
            .get_tracked_entity(id)
            .ok_or("Missing tracked cart or pig")?
            .add_pairing(&rider);
    }
    let client = rider.client.java().ok_or("Missing Java rider")?;
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let (initial, seat) = read_vehicle_passenger_updates(&mut peer, cart_id).await?;
    assert_eq!(initial, [vec![pig_id]]);
    assert!(seat.is_none());
    assert!(!cart.interact(&rider, &mut ItemStack::EMPTY.clone()));
    assert!(!rider.get_entity().has_vehicle());

    let source = CommandSender::Console.into_source(&server).with_silent();
    assert_eq!(
        server
            .command_dispatcher
            .load()
            .execute_input(
                "ride Notch mount @e[type=minecraft:minecart,limit=1]",
                &source
            )
            .map_err(|error| error.message.get_text())?,
        1
    );
    assert!(cart.get_entity().has_passenger(pig_id));
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let (passengers, seat) = read_vehicle_passenger_updates(&mut peer, cart_id).await?;
    assert!(seat.is_some());
    assert_eq!(passengers, [vec![rider.entity_id(), pig_id]]);

    rider.get_entity().set_rotation(0.0, 0.0);
    client.handle_player_input(
        &rider,
        &SPlayerInput {
            input: SPlayerInput::FORWARD,
        },
        &server,
    );
    assert_eq!(cart.get_entity().velocity.load(), Vector3::default());
    cart.tick(cart.as_ref(), &server);
    let delta_z = cart.get_entity().pos.load().z - start.z;
    assert!(
        (delta_z - 0.00075).abs() < 1.0e-12,
        "actual start displacement {delta_z}"
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_rail_input_only_overrides_braking_below_the_speed_threshold() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    let mut rail = PoweredRailLikeProperties::default(&Block::POWERED_RAIL);
    rail.shape = RailShapeStraight::EastWest;
    rail.powered = false;
    chunk.set_block_absolute_y(8, 64, 8, rail.to_state_id(&Block::POWERED_RAIL));
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);

    let start = CENTER.add_raw(0.0, 0.0625, 0.0);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        start,
        &EntityType::MINECART,
    )));
    world.spawn_entity(cart.clone());
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let entity = cart.get_entity();
    rider.get_entity().set_pos(start);
    assert!(cart.interact(&rider, &mut ItemStack::EMPTY.clone()));
    assert_mounted(entity, rider.get_entity());
    rider.get_entity().set_rotation(-90.0, 0.0);
    let client = rider.client.java().ok_or("Missing Java client")?;
    let diagonal = 0.00075 * std::f64::consts::FRAC_1_SQRT_2;
    for (input, speed, dx, dz, expected_motion) in [
        (0, 0.0, 0.0, 0.0, None),
        (SPlayerInput::FORWARD, 0.0, 0.00075, 0.0, None),
        (SPlayerInput::LEFT, 0.0, 0.0, -0.00075, None),
        (
            SPlayerInput::FORWARD | SPlayerInput::LEFT,
            0.0,
            diagonal,
            -diagonal,
            None,
        ),
        (
            SPlayerInput::FORWARD | SPlayerInput::BACKWARD,
            0.0,
            0.0,
            0.0,
            None,
        ),
        (0, 0.2, 0.075, 0.0, None),
        (SPlayerInput::FORWARD, 0.2, 0.075, 0.0, None),
        (SPlayerInput::FORWARD, 0.099, 0.075, 0.0, Some(0.0997)),
        (SPlayerInput::FORWARD, 0.101, 0.037875, 0.0, Some(0.0503485)),
        (SPlayerInput::FORWARD, -0.099, -0.0735, 0.0, Some(-0.097706)),
        (
            SPlayerInput::FORWARD,
            -0.101,
            -0.037875,
            0.0,
            Some(-0.0503485),
        ),
    ] {
        entity.set_pos(start);
        entity.velocity.store(Vector3::new(speed, 0.0, 0.0));
        client.handle_player_input(&rider, &SPlayerInput { input }, &server);
        cart.tick(cart.as_ref(), &server);
        let delta = entity.pos.load() - start;
        assert!(
            (delta.x - dx).abs() < 1.0e-12,
            "input {input}, speed {speed}: {delta:?}"
        );
        assert!(
            (delta.z - dz).abs() < 1.0e-12,
            "input {input}, speed {speed}: {delta:?}"
        );
        if let Some(expected) = expected_motion {
            let motion = entity.velocity.load();
            assert!(
                (motion - Vector3::new(expected, 0.0, 0.0)).length_squared() < 1.0e-24,
                "input {input}, speed {speed}: motion {motion:?}"
            );
            assert_eq!(delta.y, 0.0);
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_furnace_ignores_a_push_projection_below_the_java_cutoff() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    let mut rail = RailLikeProperties::default(&Block::RAIL);
    rail.shape = RailShape::EastWest;
    for x in 7..=10 {
        chunk.set_block_absolute_y(x, 63, 8, Block::STONE.default_state.id);
        chunk.set_block_absolute_y(x, 64, 8, rail.to_state_id(&Block::RAIL));
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let start = Vector3::new(8.5, 64.0625, 8.5);
    for (push_x, projected_x, next_x) in [
        (0.000_001, 0.0, 0.0768),
        (0.000_02, 1.000_000_000_2, 1.036_800_000_192),
    ] {
        let cart = AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            start,
            &EntityType::FURNACE_MINECART,
        ));
        let entity = cart.get_entity();
        entity.set_has_no_gravity(true);
        entity.velocity.store(Vector3::new(0.1, 0.0, 0.0));
        let mut nbt = NbtCompound::new();
        nbt.put_short("Fuel", 1200);
        nbt.put_double("PushX", push_x);
        nbt.put_double("PushZ", 1.0);
        cart.read_custom_nbt(&nbt);

        cart.tick(&cart, &server);

        assert!((entity.pos.load().x - 8.6).abs() < 1.0e-12);
        assert!((entity.velocity.load().x - next_x).abs() < 1.0e-12);
        let mut saved = NbtCompound::new();
        cart.write_custom_nbt(&mut saved);
        let stored_x = saved.get_double("PushX").ok_or("Missing furnace push")?;
        assert!((stored_x - projected_x).abs() < 1.0e-12);
        assert_eq!(saved.get_double("PushZ"), Some(0.0));
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_furnace_uses_the_wet_off_track_limit_after_water_contact() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for x in 7..=9 {
        for z in 7..=9 {
            for y in 63..=66 {
                chunk.set_block_absolute_y(x, y, z, Block::WATER.default_state.id);
            }
        }
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let start = Vector3::new(8.5, 64.5, 8.5);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        start,
        &EntityType::FURNACE_MINECART,
    )));
    world.spawn_entity(cart.clone());
    let entity = cart.get_entity();
    entity.set_has_no_gravity(true);
    cart.tick(cart.as_ref(), &server);
    assert_eq!(entity.pos.load(), start);
    assert!(entity.touching_water.load(Ordering::Relaxed));

    entity.set_has_no_gravity(false);
    entity.velocity.store(Vector3::new(1.3, 0.0, 0.0));
    cart.tick(cart.as_ref(), &server);
    let displacement = entity.pos.load() - start;
    assert!((displacement.x - 0.15).abs() < 1.0e-12);
    assert!((displacement.y + 0.005).abs() < 1.0e-12);
    assert!((entity.velocity.load().x - 0.15 * f64::from(0.95f32)).abs() < 1.0e-12);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopped_minecart_dismount_keeps_the_reversal_side_after_loading() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for x in 7..=9 {
        for z in 7..=9 {
            chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
        }
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let cart =
        AbstractMinecart::from_entity(Entity::new(world.clone(), CENTER, &EntityType::MINECART));
    cart.get_entity()
        .velocity
        .store(Vector3::new(0.2, 0.0, 0.0));
    cart.tick(&cart, &server);
    let mut saved = NbtCompound::new();
    cart.write_custom_nbt(&mut saved);
    assert_eq!(saved.get_bool("FlippedRotation"), Some(true));

    let restored =
        AbstractMinecart::from_entity(Entity::new(world.clone(), CENTER, &EntityType::MINECART));
    restored
        .get_entity()
        .set_rotation(cart.get_entity().yaw.load(), 0.0);
    let rider = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    assert_eq!(
        restored.vehicle_dismount_position(rider.as_ref(), &|| true),
        Some(Vector3::new(8.5, 64.0, 7.5))
    );
    restored.read_custom_nbt(&saved);
    assert_eq!(
        restored.vehicle_dismount_position(rider.as_ref(), &|| true),
        Some(Vector3::new(8.5, 64.0, 9.5))
    );
    restored.read_custom_nbt(&NbtCompound::new());
    assert_eq!(
        restored.vehicle_dismount_position(rider.as_ref(), &|| true),
        Some(Vector3::new(8.5, 64.0, 7.5))
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rideable_minecart_interaction_rechecks_the_last_seat_after_callbacks() -> TestResult {
    verify_mount_capacity_after_callbacks(|cart, rider| {
        rider.get_entity().set_pos(cart.get_entity().pos.load());
        let mut hand = ItemStack::EMPTY.clone();
        assert!(cart.interact(rider, &mut hand));
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rideable_minecart_interaction_rechecks_sneaking_after_mount_listener() -> TestResult {
    use crate::entity::player::Player;

    struct SneakOnMount {
        rider: Arc<Player>,
        fired: AtomicBool,
    }

    impl EventRwHandler<EntityMountEvent> for SneakOnMount {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityMountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_id == self.rider.entity_id()
                    && !self.fired.swap(true, Ordering::Relaxed)
                {
                    self.rider.get_entity().set_sneaking(true);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::MINECART,
    )));
    world.spawn_entity(cart.clone());
    let observer = Arc::new(SneakOnMount {
        rider: rider.clone(),
        fired: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(observer.clone(), EventPriority::Normal, None);
    let player_entity = rider.get_entity();
    player_entity.set_pos(CENTER);
    assert!(!player_entity.is_sneaking());
    let mut hand = ItemStack::EMPTY.clone();

    assert!(cart.interact(&rider, &mut hand));
    assert!(observer.fired.load(Ordering::Relaxed));
    assert!(player_entity.is_sneaking());
    assert!(!player_entity.has_vehicle());
    assert!(!cart.get_entity().has_passengers());
    assert!(!cart.interact(&rider, &mut hand));

    player_entity.set_sneaking(false);
    assert!(cart.interact(&rider, &mut hand));
    assert_mounted(cart.get_entity(), player_entity);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_classic_minecart_spawn_protection_uses_the_operator_list() -> TestResult {
    use super::vehicle_tests::outbound_packets_before_marker;
    use pumpkin_config::op::Op;
    use pumpkin_data::{dimension::Dimension, item::Item};
    use pumpkin_protocol::java::{
        client::play::{CKeepAlive, CSetPlayerInventory},
        packet_decoder::TCPNetworkDecoder,
    };
    use pumpkin_util::permission::PermissionLvl;

    let folder = tempfile::tempdir()?;
    let (server, world) =
        super::vehicle_tests::vehicle_world_with_spawn_protection(&folder, 4).await?;
    world.level_info.rcu(|current| {
        let mut level_info = (**current).clone();
        level_info.spawn_x = 8;
        level_info.spawn_z = 8;
        level_info
    });
    let (player, peer) = java_rider(&server, &world, "Notch")?;
    player.permission_lvl.store(PermissionLvl::Zero);
    player.get_entity().set_pos(Vector3::new(8.5, 65.0, 6.5));
    let client = player.client.java().ok_or("Java player")?;
    let rail = BlockPos::new(8, 65, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::STONE.default_state.id);
    chunk.set_block_absolute_y(8, 65, 8, Block::RAIL.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let click =
        |sequence| client.handle_use_item_on(&player, &cart_rail_click(rail, sequence), &server);
    assert!(world.is_in_spawn_protection(&player, &rail));
    player
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::MINECART));
    click(1)?;
    assert_eq!(placed_minecarts(&world), 1);
    assert!(player.inventory().held_item().is_empty());

    let add_operator = |id, name: &str| {
        server
            .data
            .operator_config
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .ops
            .push(Op::new(id, name.to_owned(), PermissionLvl::Two, false));
    };
    add_operator(uuid::Uuid::new_v4(), "jeb_");
    let next = ItemStack::new(1, &Item::MINECART);
    player.inventory().set_held_item(next.clone());
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let slot_id = CSetPlayerInventory::to_id(CURRENT_MC_VERSION);
    assert!(client.try_send_packet(&CKeepAlive::new(1)));
    outbound_packets_before_marker(&mut decoder, slot_id).await?;
    click(2)?;
    assert!(client.try_send_packet(&CKeepAlive::new(2)));
    let corrections = outbound_packets_before_marker(&mut decoder, slot_id).await?;
    let correction = corrections.first().ok_or("missing hand correction")?;
    let mut payload = correction.payload.as_ref();
    assert_eq!(payload.get_var_int()?.0, 0);
    assert_eq!(payload.get_var_int()?.0, 1);
    assert_eq!(payload.get_var_int()?.0, i32::from(Item::MINECART.id));
    assert_eq!(placed_minecarts(&world), 1);
    assert_eq!(player.inventory().held_item().uid, next.uid);

    let nether = server.create_world("nether".to_owned(), Dimension::THE_NETHER);
    for level in [&world, &nether] {
        level.level_info.rcu(|current| {
            let mut info = (**current).clone();
            info.spawn_dimension = Dimension::THE_NETHER.minecraft_name.to_owned();
            info.spawn_x = 8;
            info.spawn_z = 8;
            info
        });
    }
    let (visitor, _peer) = java_rider(&server, &nether, "Visitor")?;
    visitor.get_entity().set_pos(Vector3::new(8.5, 65.0, 6.5));
    let eligible = crate::net::vehicle_block_use_is_eligible;
    assert_eq!(
        [
            eligible(&player, &world, &rail),
            eligible(&visitor, &nether, &rail)
        ],
        [true, false]
    );
    nether.level.shutdown().await;
    world.level_info.rcu(|current| {
        let mut info = (**current).clone();
        info.spawn_dimension = Dimension::OVERWORLD.minecraft_name.to_owned();
        info
    });

    add_operator(player.gameprofile.id, "Notch");
    player.permission_lvl.store(PermissionLvl::Two);
    click(3)?;
    assert_eq!(placed_minecarts(&world), 2);
    assert!(player.inventory().held_item().is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn spawner_minecart_resets_then_counts_down_without_a_spawn_type() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (player, _peer) = java_rider(&server, &world, "Nearby")?;
    player.get_entity().set_pos(CENTER.add_raw(3.0, 0.0, 0.0));
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::SPAWNER_MINECART,
    )));
    let mut tag = NbtCompound::new();
    tag.put_short("Delay", -1);
    tag.put_short("MinSpawnDelay", 7);
    tag.put_short("MaxSpawnDelay", 7);
    cart.read_custom_nbt(&tag);
    world.spawn_entity(cart.clone());
    cart.tick(cart.as_ref(), &server);
    let mut saved = NbtCompound::new();
    cart.write_custom_nbt(&mut saved);
    assert_eq!(saved.get_numeric_int("Delay"), Some(6));

    let entry = |name: &str, weight| {
        let mut entity = NbtCompound::new();
        entity.put_string("id", name.to_owned());
        let mut data = NbtCompound::new();
        data.put_compound("entity", entity);
        let mut rules = NbtCompound::new();
        rules.put_int("block_light_limit", 15);
        data.put_compound("custom_spawn_rules", rules);
        let mut potential = NbtCompound::new();
        potential.put_compound("data", data);
        potential.put_int("weight", weight);
        pumpkin_nbt::tag::NbtTag::Compound(potential)
    };
    tag.put_list(
        "SpawnPotentials",
        vec![entry("minecraft:cow", 0), entry("minecraft:pig", 3)],
    );
    cart.read_custom_nbt(&tag);
    cart.tick(cart.as_ref(), &server);
    let mut after = NbtCompound::new();
    cart.write_custom_nbt(&mut after);
    assert_eq!(
        after.get_list("SpawnPotentials"),
        tag.get_list("SpawnPotentials")
    );
    let chosen = after
        .get_compound("SpawnData")
        .ok_or("no weighted selection")?;
    assert_eq!(
        chosen
            .get_compound("entity")
            .and_then(|entity| entity.get_string("id")),
        Some("minecraft:pig")
    );
    assert!(chosen.get_compound("custom_spawn_rules").is_some());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn experimental_hopper_minecart_consumes_only_at_the_first_successful_step() -> TestResult {
    use pumpkin_data::item::Item;
    use pumpkin_world::world_info::feature_flags::MINECART_IMPROVEMENTS;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    server.level_info.rcu(|current| {
        let mut next = (**current).clone();
        next.enabled_features.push(MINECART_IMPROVEMENTS.to_owned());
        next.game_rules.max_minecart_speed = 80;
        next
    });
    let chunk = ChunkData::empty_sync(0, 0);
    let mut rail = RailLikeProperties::default(&Block::RAIL);
    rail.shape = RailShape::EastWest;
    for x in 7..=14 {
        chunk.set_block_absolute_y(x, 63, 8, Block::STONE.default_state.id);
        chunk.set_block_absolute_y(x, 64, 8, rail.to_state_id(&Block::RAIL));
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::HOPPER_MINECART,
    )));
    world.spawn_entity(cart.clone());
    world.spawn_item_at(
        Vector3::new(9.1, 65.0, 8.5),
        ItemStack::new(1, &Item::APPLE),
    );
    world.spawn_item_at(
        Vector3::new(11.25, 65.0, 8.5),
        ItemStack::new(1, &Item::PAPER),
    );
    cart.get_entity()
        .velocity
        .store(Vector3::new(3.0, 0.0, 0.0));
    cart.tick(cart.as_ref(), &server);
    assert!(cart.get_entity().pos.load().x > 11.0);
    let inventory = cart
        .get_container_inventory()
        .ok_or("Missing hopper inventory")?;
    assert_eq!(inventory.get_stack(0).item, &Item::APPLE);
    assert!(inventory.get_stack(1).is_empty());
    cart.get_entity().velocity.store(Vector3::default());
    cart.tick(cart.as_ref(), &server);
    assert_eq!(inventory.get_stack(1).item, &Item::PAPER);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn tnt_vehicle_fuse_keeps_the_igniting_player_as_damage_cause() -> TestResult {
    check_fuse_credit(false).await
}

#[tokio::test]
async fn tnt_vehicle_fuse_keeps_credit_after_the_igniter_disconnects() -> TestResult {
    check_fuse_credit(true).await
}

async fn check_fuse_credit(disconnect: bool) -> TestResult {
    use pumpkin_data::damage::DamageType;
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Igniter")?;
    player.get_entity().set_pos(CENTER.add_raw(12.0, 0.0, 0.0));
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::TNT_MINECART,
    )));
    let pig = PigEntity::new(Entity::new(
        world.clone(),
        CENTER.add_raw(6.5, 0.0, 0.0),
        &EntityType::PIG,
    ));
    world.spawn_entity(cart.clone());
    world.spawn_entity(pig.clone());
    assert!(cart.damage_with_context(
        cart.as_ref(),
        1.0,
        DamageType::IN_FIRE,
        None,
        None,
        Some(player.as_ref())
    ));
    let igniter = player.gameprofile.id;
    if disconnect {
        player.remove().await;
        assert!(world.get_player_by_uuid(igniter).is_none());
    }
    drop(player);
    for _ in 0..40 {
        if cart.get_entity().is_removed() {
            break;
        }
        cart.tick(cart.as_ref(), &server);
    }
    assert!(cart.get_entity().is_removed());
    assert_eq!(
        pig.get_living_entity()
            .ok_or("Missing victim")?
            .last_hurt_by_player
            .load(),
        Some(igniter)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn vehicle_vibrations_select_frequency_then_attenuate_power() -> TestResult {
    use crate::block::entities::{BlockEntity, sculk_sensor::SculkSensorBlockEntity};
    use crate::world::game_event::GameEventContext;
    use pumpkin_data::block_properties::SculkSensorLikeProperties;

    let folder = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&folder).await?;
    let sensor_pos = BlockPos::new(8, 64, 8);
    let source = BlockPos::new(4, 64, 8).to_centered_f64();
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::SCULK_SENSOR.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let sensor = Arc::new(SculkSensorBlockEntity::new(sensor_pos));
    world.add_block_entity(sensor.clone());
    let advance = || {
        world
            .level_time
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .world_age += 1;
        sensor.tick(&world);
    };
    let frequency = || sensor.last_vibration_frequency.load(Ordering::Relaxed);
    world.emit_game_event_with_context(
        GameEvent::EntityPlace.name(),
        source,
        &GameEventContext::new(None, Some(Block::WHITE_WOOL.default_state)),
    );
    let mut tag = NbtCompound::new();
    sensor.write_nbt(&mut tag);
    assert!(
        tag.get_compound("listener")
            .and_then(|listener| listener.get_compound("selector"))
            .is_some_and(|selector| selector.get("event").is_none())
    );
    for event in [GameEvent::Step, GameEvent::EntityPlace, GameEvent::Step] {
        world.emit_game_event_with_context(
            event.name(),
            source,
            &GameEventContext::new(None, Some(Block::STONE.default_state)),
        );
    }
    for _ in 0..4 {
        advance();
        assert_eq!(frequency(), 0);
    }
    super::vehicle_tests::activate_sensor_chunks(&world);
    advance();
    assert_eq!(frequency(), 14);
    let props = SculkSensorLikeProperties::from_state_id(world.get_block_state(&sensor_pos).id);
    assert_eq!(props.power, 8);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn minecart_vehicle_hit_stops_after_removal_during_damage_or_destruction() -> TestResult {
    use crate::plugin::api::events::vehicle::{
        vehicle_damage::VehicleDamageEvent, vehicle_destroy::VehicleDestroyEvent,
    };
    use pumpkin_data::damage::DamageType;

    struct RemoveOnDamage(Arc<AbstractMinecart>);
    impl EventRwHandler<VehicleDamageEvent> for RemoveOnDamage {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut VehicleDamageEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.vehicle_id == self.0.get_entity().entity_id {
                    self.0.get_entity().remove();
                }
            })
        }
    }

    struct DestroyOnce(Arc<AbstractMinecart>, AtomicBool);
    impl EventRwHandler<VehicleDestroyEvent> for DestroyOnce {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut VehicleDestroyEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.vehicle_id == self.0.get_entity().entity_id
                    && !self.1.swap(true, Ordering::Relaxed)
                {
                    self.0.damage(self.0.as_ref(), 5.0, DamageType::GENERIC);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let spawn = || {
        let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::MINECART,
        )));
        world.spawn_entity(cart.clone());
        cart
    };
    let drops = || {
        world
            .entities
            .load()
            .iter()
            .filter(|entity| entity.get_entity().entity_type == &EntityType::ITEM)
            .count()
    };
    let removed = spawn();
    server
        .plugin_manager
        .register_blocking::<VehicleDamageEvent, _>(
            Arc::new(RemoveOnDamage(removed.clone())),
            EventPriority::Normal,
            None,
        );
    assert!(removed.damage(removed.as_ref(), 5.0, DamageType::GENERIC));
    assert!(removed.get_entity().is_removed());
    assert_eq!(removed.vehicle.get_hurt_time(), 0);
    assert_eq!(drops(), 0);

    let destroyed = spawn();
    let listener = Arc::new(DestroyOnce(destroyed.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<VehicleDestroyEvent, _>(listener.clone(), EventPriority::Normal, None);
    destroyed.damage(destroyed.as_ref(), 5.0, DamageType::GENERIC);
    assert!(listener.1.load(Ordering::Relaxed));
    assert!(destroyed.get_entity().is_removed());
    assert_eq!(drops(), 1);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn minecart_vehicle_and_boat_ignore_mob_blast_damage_and_impulse_without_griefing()
-> TestResult {
    use super::{BlockInteraction, Explosion};
    use crate::entity::vehicle::boat::BoatEntity;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER.add_raw(-1.6, 0.0, 0.0),
        &EntityType::MINECART,
    )));
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER.add_raw(1.6, 0.0, 0.0),
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(cart.clone());
    world.spawn_entity(boat.clone());
    let owner = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    let blast =
        Explosion::new(1.0, CENTER, BlockInteraction::Keep).with_indirect_source(Some(owner));
    let (player, _peer) = java_rider(&server, &world, "Shooter")?;
    player.get_entity().set_pos(CENTER.add_raw(6.0, 0.0, 0.0));
    let player_blast =
        Explosion::new(1.0, CENTER, BlockInteraction::Keep).with_source(player.as_ref());
    for enabled in [false, true] {
        world.level_info.rcu(|current| {
            let mut info = (**current).clone();
            info.game_rules.mob_griefing = enabled;
            info
        });
        assert!(!boat.ignore_explosion(&player_blast, &world));
        assert!(!cart.ignore_explosion(&player_blast, &world));
        blast.explode(&world);
        for vehicle in [&cart.vehicle, &boat.vehicle] {
            assert_eq!(vehicle.get_damage() > 0.0, enabled);
            assert_eq!(
                vehicle.entity.velocity.load() != Vector3::default(),
                enabled
            );
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn killing_a_chest_boat_emits_one_death_and_scatters_only_cargo() -> TestResult {
    use crate::entity::{RemovalReason, item::ItemEntity, vehicle::boat::BoatEntity};
    use pumpkin_data::item::Item;

    struct Deaths(AtomicUsize);
    impl EventRwHandler<GenericGameEvent> for Deaths {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key == GameEvent::EntityDie.name() {
                    assert_eq!(event.position, CENTER);
                    self.0.fetch_add(1, Ordering::Relaxed);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_CHEST_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    cargo.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
    let deaths = Arc::new(Deaths(AtomicUsize::new(0)));
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(deaths.clone(), EventPriority::Normal, None);
    boat.kill(boat.as_ref());
    boat.kill(boat.as_ref());
    assert_eq!(deaths.0.load(Ordering::Relaxed), 1);
    assert!(boat.get_entity().removal_reason.load() == Some(RemovalReason::Killed));
    let drops: Vec<_> = world
        .entities
        .load()
        .iter()
        .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
        .map(|item| {
            item.get_item_stack()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_item()
        })
        .collect();
    assert_eq!(drops, [&Item::DIAMOND]);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn damaged_vehicles_drop_named_items_at_the_exact_vehicle_position() -> TestResult {
    use crate::entity::{RemovalReason, item::ItemEntity, vehicle::boat::BoatEntity};
    use pumpkin_data::{damage::DamageType, data_component_impl::CustomNameImpl, item::Item};
    use pumpkin_util::text::TextComponent;

    let folder = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let pos = Vector3::new(8.99, 64.125, 8.01);
    let vehicles: [(Arc<dyn EntityBase>, &Item); 2] = [
        (
            Arc::new(BoatEntity::new(Entity::new(
                world.clone(),
                pos,
                &EntityType::OAK_BOAT,
            ))),
            &Item::OAK_BOAT,
        ),
        (
            Arc::new(AbstractMinecart::from_entity(Entity::new(
                world.clone(),
                pos,
                &EntityType::MINECART,
            ))),
            &Item::MINECART,
        ),
    ];
    for (vehicle, expected) in vehicles {
        assert!(world.spawn_entity(vehicle.clone()));
        vehicle
            .get_entity()
            .set_custom_name(TextComponent::text("Ferry"));
        vehicle.damage(vehicle.as_ref(), 5.0, DamageType::GENERIC);
        let entities = world.entities.load();
        let mut drops = entities
            .iter()
            .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
            .filter(|item| {
                item.get_item_stack()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get_item()
                    == expected
            });
        let drop = drops.next().ok_or("missing vehicle drop")?;
        assert!(drops.next().is_none());
        assert_eq!(drop.get_entity().pos.load(), pos);
        let stack = drop
            .get_item_stack()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let name = stack
            .get_data_component::<CustomNameImpl>()
            .ok_or("missing vehicle name")?;
        assert_eq!(name.name.clone().get_text(), "Ferry");
        assert!(vehicle.get_entity().removal_reason.load() == Some(RemovalReason::Killed));
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn detached_hulls_cannot_drop_while_their_chunk_is_being_written() -> TestResult {
    use crate::entity::{
        RemovalReason, ai::test_support::world as test_world, vehicle::boat::BoatEntity,
    };
    use pumpkin_data::damage::DamageType;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let hulls: [Arc<dyn EntityBase>; 2] = [
        Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        ))),
        Arc::new(AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::MINECART,
        ))),
    ];
    for hull in &hulls {
        world.spawn_entity_non_save(hull.clone());
    }
    let pos = hulls[0].get_entity().chunk_pos.load();
    // Pause at the handoff itself, even when the chunk write can finish synchronously.
    let selected = std::iter::once(pos).collect();
    let (mut snapshots, busy) = world.capture_entity_chunks(
        &world.entities.load_full(),
        &selected,
        Some(&selected),
        true,
    );
    assert!(busy.is_empty());
    let detached = world.detach_saved_entities(&mut snapshots);
    assert_eq!(detached.len(), hulls.len());
    assert!(world.entities.load().is_empty());
    for hull in &hulls {
        hull.damage(hull.as_ref(), 5.0, DamageType::GENERIC);
        assert!(hull.get_entity().removal_reason.load() == Some(RemovalReason::UnloadedToChunk));
        assert!(world.entities.load().is_empty());
    }
    let destinations = world
        .prepare_entity_destinations(&mut snapshots, &mut rustc_hash::FxHashSet::default())
        .await;
    world.save_entities_by_chunk(destinations, snapshots, &selected, true);
    let chunk = world.level.get_entity_chunk(pos).await;
    let restored = world
        .activate_entity_chunk(&chunk)
        .ok_or("already active")?;
    assert_eq!(restored.len(), hulls.len());
    for hull in &hulls {
        assert!(
            restored
                .iter()
                .any(|entity| entity.get_entity().entity_uuid == hull.get_entity().entity_uuid)
        );
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn hopper_transfer_across_chunks_saves_both_carts_together() -> TestResult {
    use crate::{
        block::entities::hopper::HopperBlockEntity,
        entity::{ai::test_support::world as test_world, vehicle::minecart::MinecartType},
    };
    use pumpkin_data::item::Item;
    use pumpkin_inventory::Inventory;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector3::new(15.9, CENTER.y, 8.0);
    let hopper = Arc::new(AbstractMinecart::new(
        world.clone(),
        pos,
        MinecartType::Hopper,
    ));
    let chest = Arc::new(AbstractMinecart::new(
        world.clone(),
        Vector3::new(16.1, CENTER.y + 1.5, 8.0),
        MinecartType::Chest,
    ));
    let other = Arc::new(AbstractMinecart::new(
        world.clone(),
        Vector3::new(48.5, CENTER.y, 8.0),
        MinecartType::Rideable,
    ));
    let mut chunks = Vec::new();
    for cart in [&hopper, &chest, &other] {
        let chunk = world
            .level
            .get_entity_chunk(cart.get_entity().chunk_pos.load())
            .await;
        assert!(world.activate_entity_chunk(&chunk).is_some());
        world.spawn_entity_non_save(cart.clone());
        chunks.push(chunk);
    }
    let source = chest.container().ok_or("missing source")?;
    let destination = hopper.container().ok_or("missing hopper")?;
    let diamond = ItemStack::new(1, &Item::DIAMOND);
    source.set_stack(0, diamond.clone());
    let transfer = destination.begin_transfer().ok_or("retired hopper")?;
    transfer.claim(&world, pos);
    let item =
        HopperBlockEntity::take_one(source.as_ref(), 0, &diamond).ok_or("missing diamond")?;
    // The source is empty and the hopper has not yet accepted the item.
    let result = world.save_for_shutdown().await;
    assert_eq!(
        chunks[2]
            .data
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len(),
        1
    );
    assert!(result.is_err());
    for chunk in &chunks[..2] {
        assert!(
            chunk
                .data
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
    }
    assert!(
        HopperBlockEntity::add_item(Some(source.as_ref()), destination.as_ref(), item, None)
            .is_empty()
    );
    drop(transfer);
    world.shutdown().await?;

    let reopened = test_world(&folder);
    for (cart, count) in [(&hopper, 1), (&chest, 0)] {
        let saved = reopened
            .level
            .get_entity_chunk(cart.get_entity().chunk_pos.load())
            .await;
        let loaded = reopened
            .activate_entity_chunk(&saved)
            .ok_or("already active")?;
        assert_eq!(loaded.len(), 1);
        let inventory = loaded[0].get_container_inventory().ok_or("missing cargo")?;
        let stack = inventory.get_stack(0);
        assert_eq!(stack.item_count, count);
        if count == 1 {
            assert_eq!(stack.item, &Item::DIAMOND);
        }
    }
    reopened.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn cargo_capture_ignores_plain_carts() -> TestResult {
    use crate::entity::{
        RemovalReason, ai::test_support::world as test_world, vehicle::minecart::MinecartType,
    };
    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let cart = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER,
        MinecartType::Rideable,
    ));
    world.spawn_entity_non_save(cart.clone());
    world.begin_cargo_capture();
    assert!(world.remove_entity_with_reason(cart.as_ref(), RemovalReason::Killed));
    assert!(world.finish_cargo_capture().is_empty());

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn cargo_capture_remembers_completed_transfers() -> TestResult {
    use crate::entity::{ai::test_support::world as test_world, vehicle::minecart::MinecartType};
    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let hopper = AbstractMinecart::new(world.clone(), CENTER, MinecartType::Hopper);
    let inventory = hopper.container().ok_or("missing hopper")?;
    world.begin_cargo_capture();
    let transfer = inventory.begin_transfer().ok_or("retired hopper")?;
    transfer.claim(&world, CENTER);
    drop(transfer);
    assert!(
        world
            .finish_cargo_capture()
            .contains(&super::CargoScope::Hopper(
                hopper.get_entity().chunk_pos.load()
            ))
    );
    world.begin_cargo_capture();
    assert!(world.finish_cargo_capture().is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn pending_vehicle_drops_keep_only_the_empty_origin_busy() -> TestResult {
    use crate::entity::ai::test_support::world as test_world;
    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let origin = BlockPos::floored(CENTER.x, CENTER.y, CENTER.z).chunk_position();
    let neighbor = Vector2::new(origin.x + 1, origin.y);
    world.begin_cargo_capture();
    let pending = world.claim_pending_drop(CENTER);
    let (groups, busy) =
        world.capture_entity_chunks(&[], &rustc_hash::FxHashSet::default(), None, false);
    assert!(groups.is_empty());
    assert!(busy.contains(&origin));
    world.begin_cargo_capture();
    let selected = [origin, neighbor].into_iter().collect();
    let (groups, busy) = world.capture_entity_chunks(&[], &selected, Some(&selected), true);
    assert!(busy.contains(&origin));
    assert!(groups.contains_key(&neighbor));
    assert!(!groups.contains_key(&origin));
    drop(pending);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn unloaded_hopper_neighbor_does_not_block_final_save() -> TestResult {
    use crate::entity::ai::test_support::world as test_world;
    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    let chunk = world.level.get_entity_chunk(pos).await;
    assert!(world.activate_entity_chunk(&chunk).is_some());
    let _neighbor = world.claim_hopper_transfer([Vector2::new(1, 0)]);
    world.save_for_shutdown().await?;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn chunk_capture_defers_roots_crossing_during_serialization() -> TestResult {
    use crate::entity::{ai::test_support::world as test_world, vehicle::minecart::MinecartType};
    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let cart = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER,
        MinecartType::Rideable,
    ));
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    for root in [cart as Arc<dyn EntityBase>, pig] {
        let entity = root.get_entity();
        let old = entity.chunk_pos.load();
        let next = Vector2::new(old.x + 1, old.y);
        // Model a move after sampling the chunk key, before writing Pos.
        entity.pos.store(CENTER + Vector3::new(16.0, 0.0, 0.0));
        let roots = std::slice::from_ref(&root);
        let live = [old, next].into_iter().collect();
        let source = std::iter::once(old).collect();
        for (chunks, selected) in [(&live, None), (&source, Some(&source))] {
            world.begin_cargo_capture();
            let (groups, busy) =
                world.capture_entity_chunks(roots, chunks, selected, selected.is_some());
            assert!(groups.is_empty());
            assert_eq!(&busy, chunks);
        }
        entity.chunk_pos.store(next);
        world.begin_cargo_capture();
        let (groups, busy) = world.capture_entity_chunks(roots, &live, None, false);
        assert!(busy.is_empty());
        assert!(groups[&old].is_empty());
        assert_eq!(
            groups[&next][0].1.get_uuid("UUID"),
            Some(entity.entity_uuid)
        );
    }
    world.level.shutdown().await;
    Ok(())
}
