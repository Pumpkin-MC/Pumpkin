use crate::support::production::Fixture;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn guest_can_create_seeded_and_default_worlds_through_the_production_server_api() {
    Fixture::run(async |fixture| {
        let expected_default = fixture.world().level.seed.0 as i64;
        let result = fixture.request(json!({"op": "worlds"})).await;
        assert_eq!(
            result,
            json!({"seeded": 42, "existing": 42, "default": expected_default,
            "name": "fixture_seeded"})
        );
        let worlds = fixture.server.worlds.load();
        assert_eq!(
            worlds
                .iter()
                .filter(|w| w.get_world_name() == "fixture_seeded")
                .count(),
            1
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_custom_seed_survives_save_unload_and_reload() {
    Fixture::run(async |fixture| {
        let seed = (fixture.world().level.seed.0 as i64).wrapping_add(1);
        let result = fixture
            .request(json!({"op": "seed-reload", "seed": seed}))
            .await;

        assert_eq!(
            result["before"], seed,
            "the custom seed was not applied on creation"
        );
        assert_eq!(
            result["unloaded"], true,
            "the custom world must leave the server registry before reloading"
        );
        assert_eq!(
            result["after"], seed,
            "reloading without a seed must retain the saved custom seed"
        );
    })
    .await;
}
