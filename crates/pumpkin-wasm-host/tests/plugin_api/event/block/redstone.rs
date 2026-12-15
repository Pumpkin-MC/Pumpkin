use crate::support::production::{Fixture, SETUP_FLAGS, coordinates, prepare};
use pumpkin_core::block::entities::crafter::CrafterBlockEntity;
use pumpkin_data::Block;
use pumpkin_data::block_properties::CrafterLikeProperties;
use pumpkin_data::block_properties::DispenserLikeProperties;
use pumpkin_data::block_properties::DoubleBlockHalf;
use pumpkin_data::block_properties::HopperLikeProperties;
use pumpkin_data::block_properties::OakDoorLikeProperties;
use pumpkin_data::block_properties::OakFenceGateLikeProperties;
use pumpkin_data::block_properties::OakTrapdoorLikeProperties;
use pumpkin_data::block_properties::Orientation;
use pumpkin_util::math::position::BlockPos;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn guest_cancellation_and_current_override_control_all_new_redstone_dispatches() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let pos = BlockPos::new(8, 300, 8);
        prepare(&world, pos).await;
        let blocks = [
            &Block::OAK_DOOR,
            &Block::OAK_TRAPDOOR,
            &Block::OAK_FENCE_GATE,
            &Block::DISPENSER,
            &Block::DROPPER,
            &Block::CRAFTER,
            &Block::HOPPER,
        ];
        for block in blocks {
            for mode in ["cancel", "hold", "allow"] {
                fixture.mode_for(mode, "BlockRedstoneEvent").await;
                world.set_block_state(&pos.west(), Block::AIR.default_state.id, SETUP_FLAGS);
                world.set_block_state(&pos.down(), Block::STONE.default_state.id, SETUP_FLAGS);
                world.set_block_state(&pos, block.default_state.id, SETUP_FLAGS);
                if block == &Block::OAK_DOOR {
                    let mut upper = OakDoorLikeProperties::default(block);
                    upper.half = DoubleBlockHalf::Upper;
                    world.set_block_state(&pos.up(), upper.to_state_id(block), SETUP_FLAGS);
                } else {
                    world.set_block_state(&pos.up(), Block::AIR.default_state.id, SETUP_FLAGS);
                }
                // Finish setup before notifying neighbors so the event comes from the power change.
                world.set_block_state(
                    &pos.west(),
                    Block::REDSTONE_BLOCK.default_state.id,
                    SETUP_FLAGS,
                );
                world.update_neighbors(&pos.west(), None);
                let state = world.get_block_state_id(&pos);
                let powered = match block {
                    b if b == &Block::OAK_DOOR => {
                        OakDoorLikeProperties::from_state_id(state).powered
                    }
                    b if b == &Block::OAK_TRAPDOOR => {
                        OakTrapdoorLikeProperties::from_state_id(state).powered
                    }
                    b if b == &Block::OAK_FENCE_GATE => {
                        OakFenceGateLikeProperties::from_state_id(state).powered
                    }
                    b if b == &Block::CRAFTER => {
                        CrafterLikeProperties::from_state_id(state).triggered
                    }
                    b if b == &Block::HOPPER => !HopperLikeProperties::from_state_id(state).enabled,
                    _ => DispenserLikeProperties::from_state_id(state).triggered,
                };
                assert_eq!(powered, mode == "allow", "{} in {mode} mode", block.name);
                let observations = fixture.observations().await;
                assert!(
                    observations
                        .iter()
                        .any(|row| row["kind"] == "BlockRedstoneEvent"
                            && row["pos"] == json!(coordinates(pos))
                            && row["old"] == 0
                            && row["new"] == 15),
                    "{} never dispatched its redstone event",
                    block.name
                );
            }
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_crafter_callback_keeps_block_and_entity_triggered_state_in_sync() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let pos = BlockPos::new(8, 300, 8);
        prepare(&world, pos).await;
        let mut props = CrafterLikeProperties::default(&Block::CRAFTER);
        props.orientation = Orientation::NorthUp;
        world.set_block_state(&pos, props.to_state_id(&Block::CRAFTER), SETUP_FLAGS);
        let entity = world.get_block_entity(&pos).expect("crafter block entity");
        let crafter = entity
            .as_any()
            .downcast_ref::<CrafterBlockEntity>()
            .unwrap();

        // Check ordinary edges before changing the state from inside the guest callback.
        for powered in [true, false, true] {
            let source = if powered {
                &Block::REDSTONE_BLOCK
            } else {
                &Block::AIR
            };
            world.set_block_state(&pos.west(), source.default_state.id, SETUP_FLAGS);
            world.update_neighbors(&pos.west(), None);
            props = CrafterLikeProperties::from_state_id(world.get_block_state_id(&pos));
            assert_eq!(props.triggered, powered, "ordinary block-state transition");
            assert_eq!(
                crafter.is_triggered(),
                powered,
                "ordinary block-entity transition"
            );
        }

        props.orientation = Orientation::EastUp;
        let replacement = props.to_state_id(&Block::CRAFTER);
        fixture
            .request(json!({
                "mode": "set-state", "only": "BlockRedstoneEvent", "state": replacement.as_u16(),
            }))
            .await;
        world.set_block_state(&pos.west(), Block::AIR.default_state.id, SETUP_FLAGS);
        world.update_neighbors(&pos.west(), None);
        let observations = fixture.observations().await;
        let actual_state = world.get_block_state_id(&pos);
        let entity = world
            .get_block_entity(&pos)
            .expect("crafter after the callback");
        let entity_triggered = entity
            .as_any()
            .downcast_ref::<CrafterBlockEntity>()
            .unwrap()
            .is_triggered();

        assert!(
            observations
                .iter()
                .any(|row| row["kind"] == "BlockRedstoneEvent"
                    && row["pos"] == json!(coordinates(pos))
                    && row["old"] == 15
                    && row["new"] == 0),
            "the guest did not receive the falling edge"
        );
        assert_eq!(
            actual_state, replacement,
            "the guest's orientation edit must survive"
        );
        assert!(
            entity_triggered,
            "the block remains triggered after the guest edit, but its block entity was reset"
        );
    })
    .await;
}
