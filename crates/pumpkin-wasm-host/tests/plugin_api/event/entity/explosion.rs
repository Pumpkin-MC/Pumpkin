use crate::support::{
    event::{assert_observations, check_event},
    production::Fixture,
};
use pumpkin_core::plugin::api::events::entity::EntityExplodeEvent;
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
            let t = crate::support::production::coordinates(target);
            check_event!(
                fixture,
                &world,
                expected,
                EntityExplodeEvent::new(
                    world.clone(),
                    11,
                    pos.to_centered_f64(),
                    0.25,
                    vec![target]
                ),
                "EntityExplodeEvent",
                json!({"entity": 11, "blocks": [t]})
            );
            assert_observations(fixture, &expected).await;
        }
    })
    .await;
}
#[tokio::test(flavor = "multi_thread")]
async fn guest_filters_entity_explosion_positions() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let pos = BlockPos::new(8, 300, 8);
        fixture.mode("filter").await;
        let result = fixture.fire(EntityExplodeEvent::new(
            world.clone(),
            1,
            pos.to_f64(),
            0.25,
            vec![pos, pos.east()],
        ));
        assert_eq!(result.affected_blocks, vec![pos]);
        drop(result);
    })
    .await;
}
