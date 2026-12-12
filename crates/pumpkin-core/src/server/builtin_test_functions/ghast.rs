use std::sync::Arc;

use pumpkin_data::{Block, damage::DamageType, entity::EntityType};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::{GameMode, math::vector3::Vector3};

use crate::{
    entity::{Entity, EntityBase, projectile::fireball::FireballEntity},
    server::server_test_manager::server_world,
};

pub(super) async fn test_ghast_dies_to_reflected_fireball(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(9, 7, 9).await?;
    test.build_floor(9, 9, &Block::STONE).await?;

    let player = test
        .spawn_simulated_player(
            "GhastTester",
            Vector3::new(4.5, 1.0, 1.5),
            GameMode::Survival,
        )
        .await?;
    let ghast = test
        .spawn_entity("minecraft:ghast", Vector3::new(4.5, 1.0, 6.5))
        .await?;
    ghast.set_no_ai(true)?;

    let world = server_world(&test)?;
    let missing = |name: &str| GameTestError::World(format!("Spawned {name} is missing"));
    let player = world
        .get_player_by_id(player.entity_id())
        .ok_or_else(|| missing("player"))?;
    let ghast = world
        .get_entity_by_id(ghast.entity_id())
        .ok_or_else(|| missing("ghast"))?;

    let start = test.absolute_vec(Vector3::new(4.5, 3.0, 3.0));
    let direction = test.absolute_vec(Vector3::new(4.5, 3.0, 6.5)) - start;
    let shot_by = |owner: &Entity| {
        let base = Entity::new(world.clone(), start, &EntityType::FIREBALL);
        let fireball = FireballEntity::new_shot(base, owner, direction);
        // Without an explosion only the direct hit can hurt the ghast.
        fireball.set_explosion_power(0.0);
        fireball
    };

    let own_fireball = shot_by(ghast.get_entity());
    test.assert_false(
        ghast.damage_with_context(
            ghast.as_ref(),
            6.0,
            DamageType::FIREBALL,
            None,
            Some(&own_fireball),
            Some(ghast.as_ref()),
        ),
        "A fireball that no player reflected hurt the ghast",
    )?;

    test.assert_true(
        world.spawn_entity(Arc::new(shot_by(player.get_entity()))),
        "Could not spawn the reflected fireball",
    )?;
    test.succeed_when(move |test| {
        let ghast = ghast.clone();
        async move {
            test.assert_true(
                ghast
                    .get_living_entity()
                    .is_some_and(|living| living.health.load() <= 0.0),
                "The reflected fireball has not killed the ghast",
            )
        }
    })?;
    Ok(())
}
