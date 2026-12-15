use crate::support::{
    event::{assert_observations, check_event},
    production::{Fixture, SETUP_FLAGS, coordinates, prepare},
};
use pumpkin_core::{
    plugin::api::events::block::BlockExplodeEvent,
    world::explosion::{BlockInteraction, Explosion},
};
use pumpkin_data::Block;
use pumpkin_util::math::position::BlockPos;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn explosion_payloads_preserve_world_context() {
    Fixture::run(async |fixture| {
        let pos = BlockPos::new(-7, 93, 11);
        let target = pos.east();
        for world in fixture.worlds() {
            fixture.mode("cancel").await;
            let mut expected = Vec::new();
            let p = coordinates(pos);
            let t = coordinates(target);
            check_event!(
                fixture,
                &world,
                expected,
                BlockExplodeEvent::new(world.clone(), pos, 0.25, vec![target]),
                "BlockExplodeEvent",
                json!({"pos": p, "blocks": [t]})
            );
            assert_observations(fixture, &expected).await;
        }
    })
    .await;
}
#[tokio::test(flavor = "multi_thread")]
async fn guest_filtering_changes_the_blocks_destroyed_by_an_explosion() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let center = BlockPos::new(8, 300, 8);
        prepare(&world, center).await;
        for mode in ["cancel", "filter", "allow"] {
            fixture.mode(mode).await;
            world.set_block_state(&center, Block::DIRT.default_state.id, SETUP_FLAGS);
            world.set_block_state(&center.east(), Block::DIRT.default_state.id, SETUP_FLAGS);
            world.run_explosion(&Explosion::new(
                4.0,
                center.to_centered_f64(),
                BlockInteraction::Destroy,
            ));
            assert_eq!(
                world.get_block(&center),
                if mode == "cancel" {
                    &Block::DIRT
                } else {
                    &Block::AIR
                }
            );
            assert_eq!(
                world.get_block(&center.east()),
                if mode == "allow" {
                    &Block::AIR
                } else {
                    &Block::DIRT
                }
            );
            assert!(
                fixture
                    .observations()
                    .await
                    .iter()
                    .any(|row| row["kind"] == "BlockExplodeEvent")
            );
        }
    })
    .await;
}
#[tokio::test(flavor = "multi_thread")]
async fn guest_filters_block_explosion_positions() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let pos = BlockPos::new(8, 300, 8);
        fixture.mode("filter").await;
        let result = fixture.fire(BlockExplodeEvent::new(
            world.clone(),
            pos,
            0.25,
            vec![pos, pos.east()],
        ));
        assert_eq!(result.affected_blocks, vec![pos]);
        drop(result);
    })
    .await;
}
