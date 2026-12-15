use crate::support::event::{assert_observations, check_event};
use crate::support::production::{Fixture, SETUP_FLAGS, coordinates, prepare};
use pumpkin_core::block::entities::lectern::LecternBlockEntity;
use pumpkin_core::entity::EntityBase;
use pumpkin_core::plugin::api::events::player::InteractAction;
use pumpkin_core::plugin::api::events::player::PlayerBucketEmptyEvent;
use pumpkin_core::plugin::api::events::player::PlayerBucketFillEvent;
use pumpkin_core::plugin::api::events::player::PlayerInteractEvent;
use pumpkin_data::Block;
use pumpkin_data::BlockDirection;
use pumpkin_data::block_properties::LecternLikeProperties;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::server::play::SContainerButtonClick;
use pumpkin_util::Hand;
use pumpkin_util::math::position::BlockPos;
use serde_json::json;
use std::sync::Arc;

#[tokio::test(flavor = "multi_thread")]
async fn player_payloads_preserve_world_context() {
    Fixture::run(async |fixture| {
        let pos = BlockPos::new(-7, 93, 11);
        for world in fixture.worlds() {
            let simulated = fixture.player(&world).await;
            let player = simulated.player().clone();
            fixture.mode("cancel").await;
            let mut expected = Vec::new();
            let p = coordinates(pos);

            check_event!(
                fixture,
                &world,
                expected,
                PlayerBucketEmptyEvent::new(
                    world.clone(),
                    player.clone(),
                    pos,
                    "minecraft:water_bucket".into()
                ),
                "PlayerBucketEmptyEvent",
                json!({"pos": p, "bucket": "minecraft:water_bucket"})
            );
            check_event!(
                fixture,
                &world,
                expected,
                PlayerBucketFillEvent::new(
                    world.clone(),
                    player.clone(),
                    pos,
                    "minecraft:lava_bucket".into()
                ),
                "PlayerBucketFillEvent",
                json!({"pos": p, "bucket": "minecraft:lava_bucket"})
            );
            assert_observations(fixture, &expected).await;
            simulated.disconnect().await.unwrap();
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_bucket_cancellation_preserves_fluid_targets_and_survival_items() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let pos = BlockPos::new(8, 300, 8);
        prepare(&world, pos).await;
        world.set_block_state(&pos.down(), Block::STONE.default_state.id, SETUP_FLAGS);
        let simulated = fixture.player(&world).await;
        let player = simulated.player();
        player.get_entity().set_rotation(0.0, 90.0);
        for (item, placed) in [
            (&Item::WATER_BUCKET, &Block::WATER),
            (&Item::LAVA_BUCKET, &Block::LAVA),
            (&Item::POWDER_SNOW_BUCKET, &Block::POWDER_SNOW),
        ] {
            for mode in ["cancel", "allow"] {
                fixture.mode(mode).await;
                world.set_block_state(&pos, Block::AIR.default_state.id, SETUP_FLAGS);
                let stack = ItemStack::new(1, item);
                simulated.set_held_item(Hand::Right, stack.clone()).unwrap();
                fixture
                    .server
                    .item_registry
                    .on_use(&stack, player, Hand::Right);
                assert_eq!(
                    world.get_block(&pos),
                    if mode == "cancel" {
                        &Block::AIR
                    } else {
                        placed
                    }
                );
                assert_eq!(
                    simulated.held_item(Hand::Right).item,
                    if mode == "cancel" {
                        item
                    } else {
                        &Item::BUCKET
                    }
                );
                assert!(
                    fixture
                        .observations()
                        .await
                        .iter()
                        .any(|row| row["kind"] == "PlayerBucketEmptyEvent")
                );
            }
        }
        simulated.disconnect().await.unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_lectern_handler_can_cancel_or_close_the_screen_before_book_removal() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let pos = BlockPos::new(8, 300, 8);
        prepare(&world, pos).await;
        let mut state = LecternLikeProperties::default(&Block::LECTERN);
        state.has_book = true;
        world.set_block_state(&pos, state.to_state_id(&Block::LECTERN), SETUP_FLAGS);
        let lectern = Arc::new(LecternBlockEntity::new(pos));
        *lectern.book.lock().unwrap() = ItemStack::new(1, &Item::WRITABLE_BOOK);
        world.add_block_entity(lectern.clone());
        let simulated = fixture.player(&world).await;
        let player = simulated.player();
        for mode in ["cancel", "close", "allow"] {
            fixture.mode("allow").await;
            let factory = fixture
                .server
                .block_registry
                .get_screen_handler_factory(&Block::LECTERN, player, &pos, &fixture.server, &world)
                .expect("lectern factory");
            let sync_id = player
                .open_handled_screen(factory.as_ref(), Some(pos))
                .expect("open lectern");
            fixture.mode(mode).await;
            player.on_container_button_click(&SContainerButtonClick {
                window_id: VarInt(i32::from(sync_id)),
                button_id: VarInt(3),
            });
            assert_eq!(lectern.book.lock().unwrap().is_empty(), mode == "allow");
            assert_eq!(
                simulated.inventory_count(&Item::WRITABLE_BOOK),
                u32::from(mode == "allow")
            );
            assert!(
                fixture
                    .observations()
                    .await
                    .iter()
                    .any(|row| row["kind"] == "PlayerTakeLecternBookEvent")
            );
            if mode != "close" {
                player.close_handled_screen();
            }
        }
        simulated.disconnect().await.unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_preserves_optional_interaction_hand_and_face() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let pos = BlockPos::new(8, 300, 8);
        let simulated = fixture.player(&world).await;
        let player = simulated.player().clone();
        fixture.mode("cancel").await;
        for (hand, face) in [
            (Hand::Left, Some(BlockDirection::West)),
            (Hand::Right, None),
        ] {
            let result = fixture.fire(PlayerInteractEvent::new(
                &player,
                InteractAction::RightClickBlock,
                &Block::STONE,
                Some(pos),
                face,
                hand,
            ));
            assert!(result.cancelled);
        }
        let rows = fixture.observations().await;
        assert_eq!(rows[0]["hand"], "left");
        assert_eq!(rows[0]["face"], "west");
        assert_eq!(rows[1]["hand"], "right");
        assert!(rows[1]["face"].is_null());

        simulated.disconnect().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn typed_chat_handlers_register_through_the_context() {
    let state = crate::support::controlled::exercise("event").await;
    assert_eq!(*state.calls.lock().expect("calls"), ["event"]);
}
