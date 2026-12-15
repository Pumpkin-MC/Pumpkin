use crate::support::event::{assert_observations, check_event};
use crate::support::production::{Fixture, SETUP_FLAGS, coordinates, prepare};
use pumpkin_core::plugin::api::events::block::BlockBreakEvent;
use pumpkin_core::plugin::api::events::block::BlockDestroyEvent;
use pumpkin_core::plugin::api::events::block::BlockFadeEvent;
use pumpkin_core::plugin::api::events::block::BlockFormEvent;
use pumpkin_core::plugin::api::events::block::BlockFromToEvent;
use pumpkin_core::plugin::api::events::block::BlockPhysicsEvent;
use pumpkin_core::plugin::api::events::block::SpongeAbsorbEvent;
use pumpkin_data::Block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;
use serde_json::json;

pub mod explosion;
pub mod piston;
pub mod redstone;
pub mod sign;

#[tokio::test(flavor = "multi_thread")]
async fn block_payloads_preserve_world_context() {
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
                BlockBreakEvent::new(
                    world.clone(),
                    Some(player.clone()),
                    &Block::STONE,
                    pos,
                    3,
                    true
                ),
                "BlockBreakEvent",
                json!({"pos": p, "block": "minecraft:stone", "player": true})
            );
            check_event!(
                fixture,
                &world,
                expected,
                BlockDestroyEvent::new(world.clone(), &Block::TORCH, pos, true),
                "BlockDestroyEvent",
                json!({"pos": p, "block": "minecraft:torch", "should_drop": true})
            );
            check_event!(
                fixture,
                &world,
                expected,
                BlockFromToEvent::new(world.clone(), pos, target, &Block::WATER),
                "BlockFromToEvent",
                json!({"from": p, "to": t})
            );
            check_event!(
                fixture,
                &world,
                expected,
                BlockFormEvent::new(world.clone(), pos, &Block::ICE),
                "BlockFormEvent",
                json!({"pos": p})
            );
            check_event!(
                fixture,
                &world,
                expected,
                BlockFadeEvent::new(world.clone(), pos, &Block::ICE),
                "BlockFadeEvent",
                json!({"pos": p})
            );
            check_event!(
                fixture,
                &world,
                expected,
                BlockPhysicsEvent::new(world.clone(), pos, target),
                "BlockPhysicsEvent",
                json!({"pos": p, "changed": t})
            );
            check_event!(
                fixture,
                &world,
                expected,
                SpongeAbsorbEvent::new(world.clone(), pos),
                "SpongeAbsorbEvent",
                json!({"pos": p})
            );

            assert_observations(fixture, &expected).await;
            simulated.disconnect().await.unwrap();
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_can_cancel_support_destruction_and_suppress_its_drops() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let pos = BlockPos::new(8, 300, 8);
        prepare(&world, pos).await;
        for mode in ["cancel", "no-drops"] {
            fixture.mode(mode).await;
            world.set_block_state(&pos.down(), Block::STONE.default_state.id, SETUP_FLAGS);
            world.set_block_state(&pos, Block::TORCH.default_state.id, SETUP_FLAGS);
            world.set_block_state(
                &pos.down(),
                Block::AIR.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            assert_eq!(
                world.get_block(&pos),
                if mode == "cancel" {
                    &Block::TORCH
                } else {
                    &Block::AIR
                }
            );
            let observations = fixture.observations().await;
            assert!(
                observations
                    .iter()
                    .any(|row| row["kind"] == "BlockDestroyEvent"
                        && row["pos"] == json!(coordinates(pos)))
            );
        }
        assert!(
            world.entities.load().iter().all(|entity| !entity
                .get_entity()
                .entity_type
                .eq(&pumpkin_data::entity::EntityType::ITEM)),
            "suppressed destruction still dropped an item"
        );
    })
    .await;
}
