use crate::support::{
    event::{assert_observations, check_event},
    production::{Fixture, coordinates},
};
use pumpkin_core::plugin::api::events::block::SignChangeEvent;
use pumpkin_util::math::position::BlockPos;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn sign_sides_preserve_world_context() {
    Fixture::run(async |fixture| {
        let pos = BlockPos::new(-7, 93, 11);
        for world in fixture.worlds() {
            let simulated = fixture.player(&world).await;
            let player = simulated.player().clone();
            fixture.mode("cancel").await;
            let mut expected = Vec::new();
            let p = coordinates(pos);
            for front in [true, false] {
                check_event!(
                    fixture,
                    &world,
                    expected,
                    SignChangeEvent::new(
                        world.clone(),
                        player.clone(),
                        pos,
                        vec![
                            "first".into(),
                            "second".into(),
                            "third".into(),
                            "fourth".into()
                        ],
                        front
                    ),
                    "SignChangeEvent",
                    json!({"pos": p, "front": front, "lines": ["first", "second", "third", "fourth"]})
                );
            }
            assert_observations(fixture, &expected).await;
            simulated.disconnect().await.unwrap();
        }
    })
    .await;
}
#[tokio::test(flavor = "multi_thread")]
async fn guest_edits_sign_text_and_preserves_the_side() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let pos = BlockPos::new(8, 300, 8);
        let simulated = fixture.player(&world).await;
        let player = simulated.player().clone();
        fixture.mode("edit").await;
        let sign = fixture.fire(SignChangeEvent::new(
            world.clone(),
            player.clone(),
            pos,
            vec![
                "original".into(),
                String::new(),
                String::new(),
                String::new(),
            ],
            false,
        ));
        assert_eq!(sign.lines[0], "fixture edit");
        assert!(!sign.is_front_text);
        drop(sign);

        simulated.disconnect().await.unwrap();
    })
    .await;
}
