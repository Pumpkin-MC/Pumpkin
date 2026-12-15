use crate::support::event::{assert_observations, check_event};
use crate::support::production::{Fixture, coordinates};
use pumpkin_core::entity::EntityBase;
use pumpkin_core::plugin::api::events::hanging::HangingBreakByEntityEvent;
use pumpkin_core::plugin::api::events::hanging::HangingBreakEvent;
use pumpkin_core::plugin::api::events::hanging::HangingPlaceEvent;
use pumpkin_data::BlockDirection;
use pumpkin_util::math::position::BlockPos;
use serde_json::json;
use std::sync::Arc;

#[tokio::test(flavor = "multi_thread")]
async fn hanging_payloads_preserve_world_context() {
    Fixture::run(async |fixture| {
        let pos = BlockPos::new(-7, 93, 11);
        for world in fixture.worlds() {
            let simulated = fixture.player(&world).await;
            let player = simulated.player().clone();
            let entity: Arc<dyn EntityBase> = player.clone();
            fixture.mode("cancel").await;
            let mut expected = Vec::new();
            check_event!(
                fixture,
                &world,
                expected,
                HangingBreakEvent::new(entity.clone(), None),
                "HangingBreakEvent",
                json!({"entity": player.entity_id(), "remover": null})
            );
            check_event!(
                fixture,
                &world,
                expected,
                HangingBreakByEntityEvent::new(entity.clone(), entity.clone()),
                "HangingBreakByEntityEvent",
                json!({"entity": player.entity_id(), "remover": player.entity_id()})
            );
            check_event!(
                fixture,
                &world,
                expected,
                HangingPlaceEvent::new(entity, Some(player.clone()), pos, BlockDirection::East),
                "HangingPlaceEvent",
                json!({"entity": player.entity_id(), "pos": coordinates(pos), "face": "East"})
            );
            assert_observations(fixture, &expected).await;
            simulated.disconnect().await.unwrap();
        }
    })
    .await;
}
