use crate::support::event::{assert_observations, check_event};
use crate::support::production::{Fixture, SETUP_FLAGS, coordinates, prepare};
use pumpkin_core::block::entities::piston::PistonBlockEntity;
use pumpkin_core::plugin::api::events::block::BlockPistonExtendEvent;
use pumpkin_core::plugin::api::events::block::BlockPistonRetractEvent;
use pumpkin_data::Block;
use pumpkin_data::BlockDirection;
use pumpkin_data::block_properties::Facing;
use pumpkin_data::block_properties::StickyPistonLikeProperties;
use pumpkin_util::math::position::BlockPos;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn guest_piston_handlers_observe_moved_blocks_and_can_prevent_extension_and_retraction() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let pos = BlockPos::new(8, 300, 8);
        let front = pos.east();
        let moved = front.east();
        prepare(&world, pos).await;
        let mut props = StickyPistonLikeProperties::default(&Block::STICKY_PISTON);
        props.facing = Facing::East;
        world.set_block_state(&pos, props.to_state_id(&Block::STICKY_PISTON), SETUP_FLAGS);
        world.set_block_state(&front, Block::STONE.default_state.id, SETUP_FLAGS);
        world.set_block_state(&moved, Block::AIR.default_state.id, SETUP_FLAGS);
        world.set_block_state(
            &pos.up(),
            Block::REDSTONE_BLOCK.default_state.id,
            SETUP_FLAGS,
        );

        for mode in ["cancel", "allow"] {
            fixture.mode_for(mode, "BlockPistonExtendEvent").await;
            world.add_synced_block_event(pos, 0, BlockDirection::East.to_index());
            world.flush_synced_block_events();
            let state = StickyPistonLikeProperties::from_state_id(world.get_block_state_id(&pos));
            assert_eq!(state.extended, mode == "allow");
            let rows = fixture.observations().await;
            let event = rows
                .iter()
                .find(|row| row["kind"] == "BlockPistonExtendEvent")
                .expect("extension event");
            assert_eq!(event["blocks"], json!([coordinates(front)]));
            assert_eq!(event["world"], world.get_world_name());
            if mode == "cancel" {
                assert_eq!(world.get_block(&front), &Block::STONE);
            }
        }
        // Finish this piston's movement without running unrelated block ticks.
        for _ in 0..3 {
            for at in [pos, front, moved] {
                if let Some(entity) = world.get_block_entity(&at) {
                    entity.tick(&world);
                }
            }
        }
        assert_eq!(world.get_block(&moved), &Block::STONE);
        world.set_block_state(&pos.up(), Block::AIR.default_state.id, SETUP_FLAGS);
        for mode in ["cancel", "allow"] {
            fixture.mode_for(mode, "BlockPistonRetractEvent").await;
            world.add_synced_block_event(pos, 1, BlockDirection::East.to_index());
            world.flush_synced_block_events();
            let rows = fixture.observations().await;
            let event = rows
                .iter()
                .find(|row| row["kind"] == "BlockPistonRetractEvent")
                .expect("retraction event");
            assert_eq!(event["blocks"], json!([coordinates(moved)]));
            if mode == "cancel" {
                assert_eq!(world.get_block(&moved), &Block::STONE);
            }
        }
        for _ in 0..3 {
            for at in [pos, front, moved] {
                if let Some(entity) = world.get_block_entity(&at) {
                    entity.tick(&world);
                }
            }
        }
        assert_eq!(world.get_block(&front), &Block::STONE);
        assert_eq!(world.get_block(&moved), &Block::AIR);
    })
    .await;
}

#[derive(Debug)]
struct MovingPullOutcome {
    blocks: Vec<[i32; 3]>,
    piston_extended: bool,
    stone_at_source: bool,
    stone_at_destination: bool,
}

async fn retract_moving_block(adhesive: &Block, protect: bool, pos: BlockPos) -> MovingPullOutcome {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let front = pos.east();
        let pull = front.east();
        let attached = pull.up();
        prepare(&world, pos).await;
        let mut props = StickyPistonLikeProperties::default(&Block::STICKY_PISTON);
        props.facing = Facing::East;
        world.set_block_state(&pos, props.to_state_id(&Block::STICKY_PISTON), SETUP_FLAGS);
        world.set_block_state(&front, adhesive.default_state.id, SETUP_FLAGS);
        world.set_block_state(&attached, Block::STONE.default_state.id, SETUP_FLAGS);
        world.set_block_state(
            &pos.up(),
            Block::REDSTONE_BLOCK.default_state.id,
            SETUP_FLAGS,
        );
        world.update_neighbors(&pos.up(), None);
        world.flush_synced_block_events();
        assert!(StickyPistonLikeProperties::from_state_id(world.get_block_state_id(&pos)).extended);

        // Stop before the third tick finishes the moving blocks.
        for _ in 0..2 {
            for at in [front, pull] {
                world
                    .get_block_entity(&at)
                    .expect("extending piston block entity")
                    .tick(&world);
            }
        }
        assert_eq!(world.get_block(&pull), &Block::MOVING_PISTON);
        let moving = world.get_block_entity(&pull).unwrap();
        let moving = moving.as_any().downcast_ref::<PistonBlockEntity>().unwrap();
        assert!(moving.extending && moving.last_progress.load() >= 0.5);
        assert_eq!(moving.pushed_block_state.id, adhesive.default_state.id);
        assert_eq!(world.get_block(&attached), &Block::STONE);
        fixture
            .request(json!({
                "mode": if protect { "protect-block" } else { "allow" },
                "only": "BlockPistonRetractEvent", "protect": coordinates(attached),
            }))
            .await;
        world.set_block_state(&pos.up(), Block::AIR.default_state.id, SETUP_FLAGS);
        world.add_synced_block_event(pos, 1, BlockDirection::East.to_index());
        world.flush_synced_block_events();
        let observations = fixture.observations().await;
        let event = observations
            .iter()
            .find(|row| row["kind"] == "BlockPistonRetractEvent")
            .expect("moving-block retraction event");
        let mut blocks: Vec<[i32; 3]> = serde_json::from_value(event["blocks"].clone()).unwrap();
        blocks.sort_unstable();
        for _ in 0..3 {
            for at in [pos, front, pull, attached, attached.west()] {
                if let Some(entity) = world.get_block_entity(&at) {
                    entity.tick(&world);
                }
            }
        }
        MovingPullOutcome {
            blocks,
            piston_extended: StickyPistonLikeProperties::from_state_id(
                world.get_block_state_id(&pos),
            )
            .extended,
            stone_at_source: world.get_block(&attached) == &Block::STONE,
            stone_at_destination: world.get_block(&attached.west()) == &Block::STONE,
        }
    })
    .await
}

async fn check_moving_block_protection(adhesive: &Block) {
    let pos = BlockPos::new(8, 300, 8);
    let allowed = retract_moving_block(adhesive, false, pos).await;
    let protected = retract_moving_block(adhesive, true, pos).await;
    assert!(
        allowed.stone_at_destination && !allowed.stone_at_source && !allowed.piston_extended,
        "{}: the allowed control did not pull the attached stone: {allowed:?}",
        adhesive.name
    );
    let pull = pos.east().east();
    let expected = [coordinates(pull), coordinates(pull.up())];
    assert!(
        allowed.blocks == expected
            && protected.blocks == expected
            && protected.stone_at_source
            && !protected.stone_at_destination
            && protected.piston_extended,
        "{}: the guest must see both affected blocks and prevent the pull when it protects the attached stone; allowed={allowed:?}, protected={protected:?}",
        adhesive.name
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_moving_slime_retraction_reports_and_protects_attached_blocks() {
    check_moving_block_protection(&Block::SLIME_BLOCK).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_moving_honey_retraction_reports_and_protects_attached_blocks() {
    check_moving_block_protection(&Block::HONEY_BLOCK).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn piston_payloads_preserve_world_context() {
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
                BlockPistonExtendEvent::new(world.clone(), pos, "East".into(), vec![target]),
                "BlockPistonExtendEvent",
                json!({"pos": p, "direction": "East", "blocks": [t]})
            );
            check_event!(
                fixture,
                &world,
                expected,
                BlockPistonRetractEvent::new(world.clone(), pos, "West".into(), vec![target]),
                "BlockPistonRetractEvent",
                json!({"pos": p, "direction": "West", "blocks": [t]})
            );
            assert_observations(fixture, &expected).await;
        }
    })
    .await;
}
