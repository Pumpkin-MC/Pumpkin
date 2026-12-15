pub mod explosion;
use crate::support::event::{assert_observations, check_event};
use crate::support::production::{Fixture, coordinates};
use pumpkin_core::plugin::api::events::entity::EntityDamageByBlockEvent;
use pumpkin_core::plugin::api::events::entity::EntityDamageByEntityEvent;
use pumpkin_core::plugin::api::events::entity::EntityDamageEvent;
use pumpkin_data::damage::DamageType;
use pumpkin_util::math::position::BlockPos;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn entity_payloads_preserve_world_context() {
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
                EntityDamageEvent::new(world.clone(), 11, DamageType::GENERIC, 7.0),
                "EntityDamageEvent",
                json!({"entity": 11, "damage": 7.0})
            );
            check_event!(
                fixture,
                &world,
                expected,
                EntityDamageByBlockEvent {
                    world: world.clone(),
                    entity_id: 11,
                    damager_pos: Some(pos),
                    damage: 7.0,
                    cause: "fixture".into(),
                    cancelled: false
                },
                "EntityDamageByBlockEvent",
                json!({"entity": 11, "damager": p, "damage": 7.0})
            );
            check_event!(
                fixture,
                &world,
                expected,
                EntityDamageByEntityEvent {
                    world: world.clone(),
                    entity_id: 11,
                    damager_id: 12,
                    shooter_uuid: Some(player.gameprofile.id),
                    damage: 7.0,
                    cause: "projectile".into(),
                    cancelled: false
                },
                "EntityDamageByEntityEvent",
                json!({"entity": 11, "damager": 12,
                "shooter": player.gameprofile.id.to_string(), "damage": 7.0})
            );
            assert_observations(fixture, &expected).await;
            simulated.disconnect().await.unwrap();
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_edits_damage_without_adding_a_shooter() {
    Fixture::run(async |fixture| {
        let world = fixture.world();
        fixture.mode("edit").await;
        let damage = fixture.fire(EntityDamageByEntityEvent {
            world: world.clone(),
            entity_id: 1,
            damager_id: 2,
            shooter_uuid: None,
            damage: 9.0,
            cause: "fixture".into(),
            cancelled: false,
        });
        assert_eq!(damage.damage, 2.5);
        assert!(damage.shooter_uuid.is_none());
        drop(damage);
    })
    .await;
}
