use crate::support::production::Fixture;
use pumpkin_core::plugin::api::events::block::BlockPhysicsEvent;
use pumpkin_util::math::position::BlockPos;
use std::sync::Arc;

#[tokio::test(flavor = "multi_thread")]
async fn repeated_event_reads_and_writes_release_world_handles() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        let pos = BlockPos::new(8, 300, 8);
        fixture.mode("cancel").await;
        let before = Arc::strong_count(&world);
        for _ in 0..64 {
            assert!(
                fixture
                    .fire(BlockPhysicsEvent::new(world.clone(), pos, pos.east()))
                    .cancelled
            );
        }
        assert_eq!(
            Arc::strong_count(&world),
            before,
            "event world handles were retained"
        );
    })
    .await;
}
