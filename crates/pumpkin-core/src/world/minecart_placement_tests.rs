use super::{
    World,
    vehicle_tests::{TestResult, java_rider, vehicle_world},
};
use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;
use crate::{
    block::BlockBehaviour,
    entity::{
        EntityBase,
        vehicle::minecart::{AbstractMinecart, MinecartType},
    },
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        api::events::entity::entity_spawn::EntitySpawnEvent, server::packet::PacketSentEvent,
    },
    server::Server,
};
use pumpkin_data::{Block, entity::EntityType, item_stack::ItemStack, packet::CURRENT_MC_VERSION};
use pumpkin_protocol::{packet::MultiVersionJavaPacket, ser::NetworkReadExt};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
use pumpkin_world::{chunk::ChunkData, cylindrical_chunk_iterator::Cylindrical};
use std::sync::{
    Arc, PoisonError,
    atomic::{AtomicBool, Ordering},
};
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_minecart_placement_does_not_reregister_removed_cart() -> TestResult {
    assert_classic_minecart_placement_publication(CartPlacement::Java).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dispensed_classic_minecart_commits_source_and_remains_removed() -> TestResult {
    assert_classic_minecart_placement_publication(CartPlacement::Dispenser).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_classic_minecart_placement_commits_the_addressed_source() -> TestResult {
    assert_classic_minecart_placement_publication(CartPlacement::Bedrock).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn experimental_minecart_placement_rechecks_occupancy_after_spawn_callback() -> TestResult {
    use pumpkin_data::{item::Item, statistic::StatisticCategory};
    use pumpkin_world::world_info::feature_flags::MINECART_IMPROVEMENTS;

    struct FillRail {
        world: Arc<World>,
        cart: Arc<dyn EntityBase>,
    }

    impl EventRwHandler<EntitySpawnEvent> for FillRail {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.world.add_entity_silent(self.cart.clone());
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    server.level_info.rcu(|current| {
        let mut next = (**current).clone();
        next.enabled_features.push(MINECART_IMPROVEMENTS.to_owned());
        next
    });
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    let client = player.client.java().ok_or("Java player")?;
    player.get_entity().set_pos(Vector3::new(8.5, 65.0, 6.5));
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::STONE.default_state.id);
    chunk.set_block_absolute_y(8, 65, 8, Block::RAIL.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);

    let position = Vector3::new(8.5, 65.0 + 0.0625, 8.5);
    let cart = AbstractMinecart::create(
        world.clone(),
        position,
        MinecartType::Rideable,
        &ItemStack::new(1, &Item::MINECART),
        None,
    );
    assert!(cart.uses_experimental_movement());
    let cart: Arc<dyn EntityBase> = Arc::new(cart);
    let blocker = cart.get_entity().entity_id;
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(
            Arc::new(FillRail {
                world: world.clone(),
                cart,
            }),
            EventPriority::Normal,
            None,
        );

    let stack = ItemStack::new(1, &Item::MINECART);
    player.inventory().set_held_item(stack.clone());
    assert_eq!(placed_minecarts(&world), 0);
    client.handle_use_item_on(
        &player,
        &cart_rail_click(BlockPos::new(8, 65, 8), 1),
        &server,
    )?;

    assert!(world.get_entity_by_id(blocker).is_some());
    assert_eq!(placed_minecarts(&world), 1);
    assert_eq!(player.inventory().held_item().uid, stack.uid);
    assert_eq!(player.inventory().held_item().item_count, 1);
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::MINECART.id)),
        0
    );
    world.level.shutdown().await;
    Ok(())
}

pub(super) fn timed_rail_placement_stack(group: &str) -> ItemStack {
    use pumpkin_data::{
        data_component_impl::{
            ConsumableImpl, ConsumeAnimation, UseCooldownImpl, UseRemainderImpl,
        },
        item::Item,
    };

    let mut stack = ItemStack::new(1, &Item::MINECART);
    stack.set_data_component(ConsumableImpl::new(
        1.0,
        ConsumeAnimation::Eat,
        None,
        false,
        std::borrow::Cow::Borrowed(&[]),
    ));
    stack.set_data_component(UseCooldownImpl {
        seconds: 2.0,
        cooldown_group: Some(group.to_owned()),
    });
    stack.set_data_component(UseRemainderImpl {
        remainder: Some(ItemStack::new(1, &Item::STICK)),
    });
    stack
}

pub(super) fn placed_minecarts(world: &World) -> usize {
    world
        .entities
        .load()
        .iter()
        .filter(|entity| entity.get_entity().entity_type == &EntityType::MINECART)
        .count()
}

pub(super) fn cart_rail_click(
    rail: BlockPos,
    sequence: i32,
) -> pumpkin_protocol::java::server::play::SUseItemOn {
    pumpkin_protocol::java::server::play::SUseItemOn {
        hand: 0.into(),
        position: rail,
        face: 1.into(),
        cursor_pos: Vector3::new(0.5, 0.5, 0.5),
        inside_block: false,
        is_against_world_border: false,
        sequence: sequence.into(),
    }
}

enum CartPlacement {
    Java,
    Bedrock,
    Dispenser,
}

struct RemovePlacedCart {
    player: Arc<crate::entity::player::Player>,
    source: Option<Arc<crate::block::entities::dispenser::DispenserBlockEntity>>,
    id: std::sync::atomic::AtomicI32,
    source_consumed: AtomicBool,
    removed: tokio::sync::Notify,
}
impl EventRwHandler<PacketSentEvent> for RemovePlacedCart {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_data::item::Item;
        use pumpkin_inventory::inventory::Inventory;
        use pumpkin_protocol::java::client::play::CSpawnEntity;

        Box::pin(async move {
            if event.packet_id != CSpawnEntity::to_id(CURRENT_MC_VERSION) {
                return;
            }
            let world = event.player.world();
            if let Ok(id) = event.payload.as_ref().get_var_int()
                && let Some(tracked) = world.entity_tracker.get_tracked_entity(id.0)
                && tracked.entity.get_entity().entity_type == &EntityType::MINECART
            {
                self.id.store(id.0, Ordering::Relaxed);
                if let Some(source) = &self.source {
                    self.source_consumed
                        .store(source.get_stack(0).is_empty(), Ordering::Relaxed);
                    source.set_stack(0, ItemStack::new(1, &Item::STICK));
                }
                world.remove_entity(tracked.entity.as_ref());
                self.removed.notify_one();
            }
        })
    }
}

// The Java packet writer can run after remainder delivery. Replace the hand
// synchronously at the use statistic, before the remainder is applied.
impl EventRwHandler<PlayerStatisticIncrementEvent> for RemovePlacedCart {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        _: &'a mut PlayerStatisticIncrementEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            use pumpkin_data::item::Item;
            let inventory = self.player.inventory();
            self.source_consumed
                .store(inventory.get_slot(0).is_empty(), Ordering::Relaxed);
            inventory.set_slot(0, ItemStack::new(1, &Item::STONE));
            inventory.set_selected_slot(1);
        })
    }
}

struct SelectOtherSlotBeforeCartSpawn {
    player: Arc<crate::entity::player::Player>,
    active: AtomicBool,
}

impl EventRwHandler<EntitySpawnEvent> for SelectOtherSlotBeforeCartSpawn {
    fn handle<'a>(&'a self, _: &'a Arc<Server>, _: &'a mut EntitySpawnEvent) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.active.load(Ordering::Relaxed) {
                self.player.inventory().set_selected_slot(1);
            }
        })
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "All three placement entry points share the spawn observer."
)]
async fn assert_classic_minecart_placement_publication(placement: CartPlacement) -> TestResult {
    use crate::block::{
        OnScheduledTickArgs, blocks::redstone::dispenser::DispenserBlock,
        entities::dispenser::DispenserBlockEntity,
    };
    use pumpkin_data::{
        block_properties::{DispenserLikeProperties, Facing},
        item::Item,
        statistic::StatisticCategory,
    };
    use pumpkin_inventory::inventory::Inventory;
    use pumpkin_protocol::bedrock::server::inventory_transaction::TransactionData;
    use std::sync::atomic::AtomicI32;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    let client = player.client.java().ok_or("Java player")?;
    client.player.store(Arc::new(Some(player.clone())));
    player.get_entity().set_pos(Vector3::new(8.5, 65.0, 6.5));
    player.watched_section.store(Cylindrical::new(
        Vector2::new(0, 0),
        std::num::NonZeroU8::new(4).ok_or("view distance")?,
    ));
    player
        .chunk_sender
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .mark_sent_out_of_band(Vector2::new(0, 0));
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::STONE.default_state.id);
    chunk.set_block_absolute_y(8, 65, 8, Block::RAIL.default_state.id);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    let rail = BlockPos::new(8, 65, 8);
    let position = BlockPos::new(8, 65, 9);
    let source = matches!(placement, CartPlacement::Dispenser)
        .then(|| Arc::new(DispenserBlockEntity::new(position)));
    let actor = if matches!(placement, CartPlacement::Bedrock) {
        let (bedrock, _packets) =
            super::vehicle_tests::bedrock_rider(&server, &world, "jeb_").await?;
        bedrock.get_entity().set_pos(Vector3::new(8.5, 65.0, 7.5));
        bedrock
    } else {
        player.clone()
    };
    let observer = Arc::new(RemovePlacedCart {
        player: actor.clone(),
        source: source.clone(),
        id: AtomicI32::new(-1),
        source_consumed: AtomicBool::new(false),
        removed: tokio::sync::Notify::new(),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);

    if let Some(source) = source {
        let mut props = DispenserLikeProperties::default(&Block::DISPENSER);
        props.facing = Facing::North;
        chunk.set_block_absolute_y(8, 65, 9, props.to_state_id(&Block::DISPENSER));
        world.add_block_entity(source.clone());
        source.set_stack(0, ItemStack::new(1, &Item::MINECART));
        DispenserBlock.on_scheduled_tick(OnScheduledTickArgs {
            state_id: world.get_block_state_id(&position),
            world: &world,
            block: &Block::DISPENSER,
            position: &position,
        });
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            observer.removed.notified(),
        )
        .await?;
        assert!(observer.source_consumed.load(Ordering::Relaxed));
        assert_eq!(source.get_stack(0).item, &Item::STICK);
    } else {
        const GROUP: &str = "minecraft:rail_packet_test";
        let item = timed_rail_placement_stack(GROUP);
        let paper = ItemStack::new(1, &Item::PAPER);
        actor.inventory().set_slot(1, paper.clone());
        actor.inventory().set_held_item(item.clone());
        let place = |sequence| -> TestResult {
            if let Some(bedrock) = actor.client.bedrock() {
                let mut packet =
                    super::boat_vehicle_tests::bedrock_use_item_transaction(0, &item, 0);
                let TransactionData::UseItem(data) = &mut packet.transaction_data else {
                    return Err("Expected a block-use transaction".into());
                };
                data.block_position = rail;
                data.item_in_hand_network_id = Some(item.uid);
                bedrock.handle_inventory_action(
                    &actor,
                    packet,
                    &mut crate::world::PacketRegions::default(),
                );
            } else {
                client.handle_use_item_on(&player, &cart_rail_click(rail, sequence), &server)?;
            }
            Ok(())
        };
        let select_other = Arc::new(SelectOtherSlotBeforeCartSpawn {
            player: actor.clone(),
            active: AtomicBool::new(true),
        });
        server
            .plugin_manager
            .register_blocking::<EntitySpawnEvent, _>(
                select_other.clone(),
                EventPriority::Normal,
                None,
            );
        place(1)?;
        assert_eq!(actor.inventory().get_selected_slot(), 1);
        assert_eq!(observer.id.load(Ordering::Relaxed), -1);
        assert_eq!(placed_minecarts(&world), 0);
        let uses = || actor.get_stat(StatisticCategory::Used, i32::from(Item::MINECART.id));
        assert_eq!(uses(), 0);
        assert!(!actor.is_on_cooldown(GROUP));
        assert_eq!(actor.inventory().get_slot(0).uid, item.uid);
        assert_eq!(actor.inventory().get_slot(0).item_count, 1);

        select_other.active.store(false, Ordering::Relaxed);
        actor.inventory().set_selected_slot(0);
        server
            .plugin_manager
            .register_blocking::<PlayerStatisticIncrementEvent, _>(
                observer.clone(),
                EventPriority::Normal,
                None,
            );
        place(2)?;
        if let Some(bedrock) = actor.client.bedrock() {
            bedrock.clear_player();
            bedrock.close().await;
        }
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            observer.removed.notified(),
        )
        .await?;
        assert!(observer.source_consumed.load(Ordering::Relaxed));
        assert_eq!(actor.inventory().get_slot(0).get_item(), &Item::STONE);
        assert_eq!(actor.inventory().get_slot(1).uid, paper.uid);
        let remainder = actor.inventory().get_slot(2);
        assert_eq!(remainder.get_item(), &Item::STICK);
        assert_eq!(remainder.item_count, 1);
        assert!(actor.is_on_cooldown(GROUP));
        assert_eq!(uses(), 1);
    }
    let id = observer.id.load(Ordering::Relaxed);
    assert_ne!(id, -1);
    assert!(world.get_entity_by_id(id).is_none());
    assert!(!world.entity_tracker.has_entity_with_id(id));
    world.level.shutdown().await;
    Ok(())
}

struct RemoveRailAfterPlacement(BlockPos);

impl EventRwHandler<PlayerStatisticIncrementEvent> for RemoveRailAfterPlacement {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerStatisticIncrementEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            event.player.world().set_block_state(
                &self.0,
                Block::AIR.default_state.id,
                pumpkin_world::world::BlockFlags::NOTIFY_LISTENERS,
            );
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_minecart_advancement_matches_the_clicked_rail_state() -> TestResult {
    use crate::entity::player::advancement::{
        ActiveCriterionListener, AdvancementProgress,
        predicate::{CriterionConditions, ItemUsedOnBlockPredicate, TagOrIdMatcher},
    };
    use pumpkin_data::{Advancement, Property, item::Item, item_stack::ItemStack};

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    let client = player.client.java().ok_or("Java player")?;
    player.get_entity().set_pos(Vector3::new(8.5, 65.0, 6.5));
    let rail = BlockPos::new(8, 65, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::STONE.default_state.id);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());

    let advancement = Advancement::HUSBANDRY_RIDE_A_BOAT_WITH_A_GOAT;
    let matcher = |pattern: &str| TagOrIdMatcher {
        patterns: vec![pattern.into()],
    };
    let predicate = ItemUsedOnBlockPredicate {
        blocks: Some(matcher("minecraft:powered_rail")),
        items: Some(matcher("minecraft:minecart")),
        state_key: Some("powered".into()),
        state_value: Some("true".into()),
        ..ItemUsedOnBlockPredicate::default()
    };
    {
        let mut advancements = player
            .advancements
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        advancements.set_player(&player);
        advancements.active_listeners.insert(
            "minecraft:item_used_on_block",
            vec![ActiveCriterionListener {
                advancement,
                criterion: advancement.criteria[0],
                conditions: Arc::new(CriterionConditions::ItemUsedOnBlock(predicate)),
            }],
        )
    };
    for (sequence, powered) in [(1, false), (2, true)] {
        let state = Block::POWERED_RAIL
            .with_property(
                Block::POWERED_RAIL.default_state.id,
                Property::Powered(powered),
            )
            .ok_or("Powered rail property")?;
        chunk.set_block_absolute_y(8, 65, 8, state);
        if powered {
            server
                .plugin_manager
                .register_blocking::<PlayerStatisticIncrementEvent, _>(
                    Arc::new(RemoveRailAfterPlacement(rail)),
                    EventPriority::Normal,
                    None,
                );
        }
        player
            .inventory()
            .set_held_item(ItemStack::new(1, &Item::MINECART));
        client.handle_use_item_on(&player, &cart_rail_click(rail, sequence), &server)?;
        assert!(player.inventory().held_item().is_empty());
        if powered {
            assert_eq!(world.get_block(&rail), &Block::AIR);
        }
        let advancements = player
            .advancements
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert_eq!(
            advancements
                .progress
                .map
                .get(advancement)
                .is_some_and(AdvancementProgress::is_done),
            powered,
        );
    }
    client.close();
    world.level.shutdown().await;
    Ok(())
}
