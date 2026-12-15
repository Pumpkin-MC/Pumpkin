use crate::support::event::{assert_observations, check_event};
use crate::support::production::{Fixture, SETUP_FLAGS, coordinates, prepare};
use pumpkin_core::block::entities::BlockEntity;
use pumpkin_core::block::entities::chest::ChestBlockEntity;
use pumpkin_core::block::entities::hopper::HopperBlockEntity;
use pumpkin_core::plugin::api::events::inventory::InventoryMoveItemEvent;
use pumpkin_core::plugin::api::events::inventory::InventoryOpenEvent;
use pumpkin_data::Block;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::screen::WindowType;
use pumpkin_inventory::Inventory;
use pumpkin_util::math::position::BlockPos;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[tokio::test(flavor = "multi_thread")]
async fn inventory_payloads_preserve_world_context() {
    Fixture::run(async |fixture| {
        let pos = BlockPos::new(-7, 93, 11);
        let target = pos.east();
        for world in fixture.worlds() {
            let simulated = fixture.player(&world).await;
            let player = simulated.player().clone();
            fixture.mode("cancel").await;
            let mut expected = Vec::new();
            let p = coordinates(pos);
            let t = coordinates(target);
            check_event!(
                fixture,
                &world,
                expected,
                InventoryMoveItemEvent::new(
                    world.clone(),
                    pos,
                    target,
                    "minecraft:stone".into(),
                    2
                ),
                "InventoryMoveItemEvent",
                json!({"from": p, "to": t, "item": "minecraft:stone", "amount": 2})
            );
            check_event!(
                fixture,
                &world,
                expected,
                InventoryOpenEvent::new(
                    world.clone(),
                    player.clone(),
                    Some(pos),
                    Some(WindowType::Generic9x3)
                ),
                "InventoryOpenEvent",
                json!({"pos": p, "screen": "generic-9x3"})
            );
            check_event!(
                fixture,
                &world,
                expected,
                InventoryOpenEvent::new(world.clone(), player.clone(), None, None),
                "InventoryOpenEvent",
                json!({"pos": null, "screen": null})
            );
            assert_observations(fixture, &expected).await;
            simulated.disconnect().await.unwrap();
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_inventory_open_cancellation_balances_container_viewers() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let pos = BlockPos::new(8, 300, 8);
        prepare(&world, pos).await;
        world.set_block_state(&pos, Block::CHEST.default_state.id, SETUP_FLAGS);
        let chest = Arc::new(ChestBlockEntity::new(pos));
        world.add_block_entity(chest.clone());
        let simulated = fixture.player(&world).await;
        let player = simulated.player();
        for mode in ["cancel", "cancel", "allow"] {
            fixture.mode(mode).await;
            let factory = fixture
                .server
                .block_registry
                .get_screen_handler_factory(&Block::CHEST, player, &pos, &fixture.server, &world)
                .expect("chest factory");
            let opened = player.open_handled_screen(factory.as_ref(), Some(pos));
            assert_eq!(opened.is_some(), mode == "allow");
            assert_eq!(chest.get_viewer_count(), u16::from(mode == "allow"));
            assert!(
                fixture
                    .observations()
                    .await
                    .iter()
                    .any(|row| row["kind"] == "InventoryOpenEvent"
                        && row["world"] == world.get_world_name()
                        && row["pos"] == json!(coordinates(pos)))
            );
            if opened.is_some() {
                player.close_handled_screen();
            }
            assert_eq!(chest.get_viewer_count(), 0);
        }
        simulated.disconnect().await.unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_hopper_handler_observes_transfer_locations_and_can_prevent_item_movement() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let pos = BlockPos::new(8, 300, 8);
        prepare(&world, pos).await;
        world.set_block_state(&pos, Block::HOPPER.default_state.id, SETUP_FLAGS);
        world.set_block_state(&pos.down(), Block::CHEST.default_state.id, SETUP_FLAGS);
        let hopper = Arc::new(HopperBlockEntity::new(pos));
        let chest = Arc::new(ChestBlockEntity::new(pos.down()));
        world.add_block_entity(hopper.clone());
        world.add_block_entity(chest.clone());
        hopper.set_stack(0, ItemStack::new(1, &Item::STONE));
        for mode in ["cancel", "allow"] {
            fixture.mode_for(mode, "InventoryMoveItemEvent").await;
            hopper.cooldown_time.store(0, Ordering::Relaxed);
            hopper.tick(&world);
            assert_eq!(hopper.get_stack(0).item_count, u8::from(mode == "cancel"));
            assert_eq!(chest.get_stack(0).item_count, u8::from(mode == "allow"));
            let rows = fixture.observations().await;
            let event = rows
                .iter()
                .find(|row| row["kind"] == "InventoryMoveItemEvent")
                .expect("transfer event");
            assert_eq!(event["from"], json!(coordinates(pos)));
            assert_eq!(event["to"], json!(coordinates(pos.down())));
            assert_eq!(event["world"], world.get_world_name());
        }
    })
    .await;
}
