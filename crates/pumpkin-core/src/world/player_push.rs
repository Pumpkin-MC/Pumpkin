//! Vanilla `ServerPlayer.pushEntities` for all players of a world.

use std::sync::{Arc, OnceLock};

use rayon::prelude::*;
use rustc_hash::FxHashMap;

use crate::entity::EntityBase;
use crate::entity::living::{AskEntity, PushLookup, max_entity_cramming};
use crate::entity::player::Player;
use crate::server::Server;
use crate::world::scoreboard::CollisionRule;

use super::World;

/// What the pass read about a player the first time another player met it.
#[derive(Default)]
struct Met {
    pushable: OnceLock<bool>,
    team_collision: OnceLock<Option<(String, CollisionRule)>>,
}

/// Remembers the answers about players. In a crowd every player is met by many others, and
/// both answers take locks all threads contend for: the chunk under the player and the
/// scoreboard.
struct MetPlayers(FxHashMap<i32, Met>);

impl PushLookup for MetPlayers {
    fn is_pushable(&self, entity: &dyn EntityBase) -> bool {
        let ask = || AskEntity.is_pushable(entity);
        self.0
            .get(&entity.get_entity().entity_id)
            .map_or_else(ask, |met| *met.pushable.get_or_init(ask))
    }

    fn team_collision(&self, entity: &dyn EntityBase) -> Option<(String, CollisionRule)> {
        let ask = || AskEntity.team_collision(entity);
        self.0
            .get(&entity.get_entity().entity_id)
            .map_or_else(ask, |met| met.team_collision.get_or_init(ask).clone())
    }
}

/// What every player overlaps, looked up while these were the world's lists.
#[expect(
    clippy::rc_buffer,
    reason = "The world swaps both lists as `Arc<Vec<_>>`."
)]
struct Found {
    entities: Arc<Vec<Arc<dyn EntityBase>>>,
    players: Arc<Vec<Arc<Player>>>,
    pushable: Vec<Vec<Arc<dyn EntityBase>>>,
}

/// One player after another in list order, like vanilla. Until the cramming check deals
/// damage a player's turn only adds velocity, so the overlaps are looked up for all players
/// at once, and each turn drops what died or moved out of reach since.
pub(super) fn push_entities(world: &World, players: &[Arc<Player>], server: &Server) {
    if let Some(found) = look_ahead(world, players, server) {
        take_turns(world, players, server, found);
    } else {
        for player in players {
            player.push_entities();
        }
    }
}

/// The overlaps of all players, looked up on all threads. `None` when a plugin handler is
/// registered and cramming is on: a hit runs handlers that may change anything, so every
/// turn looks for itself.
fn look_ahead(world: &World, players: &[Arc<Player>], server: &Server) -> Option<Found> {
    if server.plugin_manager.has_any_handlers() && max_entity_cramming(world) > 0 {
        return None;
    }
    let entities = world.entities.load_full();
    let listed = world.players.load_full();
    let met = MetPlayers(
        players
            .iter()
            .map(|player| (player.entity_id(), Met::default()))
            .collect(),
    );
    let pushable = players
        .par_iter()
        .map(|player| player.pushable_entities(&met))
        .collect();
    Some(Found {
        entities,
        players: listed,
        pushable,
    })
}

/// The turns of `players`, each with the entities found for it.
fn take_turns(world: &World, players: &[Arc<Player>], server: &Server, found: Found) {
    let mut look_again = false;
    for (player, pushable) in players.iter().zip(found.pushable) {
        // A hit also adds entities (a parrot from a shoulder, death drops), and players come
        // and go from other tasks: a new list makes the turn look again, even when the
        // newcomer can't be pushed.
        look_again = look_again
            || !Arc::ptr_eq(&found.entities, &world.entities.load())
            || !Arc::ptr_eq(&found.players, &world.players.load());
        let pos = player.position();
        if look_again {
            player.push_entities();
        } else if player.push_entities_among(pushable) {
            // `look_ahead` saw no handler or no cramming, but either can arrive while the
            // pass runs: after a hit a plugin may have changed anything.
            look_again = server.plugin_manager.has_any_handlers();
        }
        // Cramming damage can set off a death protection that teleports the player.
        look_again |= player.position() != pos;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use pumpkin_data::entity::EntityType;
    use pumpkin_data::game_rules::{GameRule, GameRuleValue};
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_util::text::TextComponent;
    use pumpkin_util::text::color::NamedColor;
    use rand::rngs::StdRng;
    use rand::{RngExt, SeedableRng};

    use super::*;
    use crate::entity::Entity;
    use crate::entity::passive::cow::CowEntity;
    use crate::entity::player::shoulders::SHOULDER_RELEASE_DELAY;
    use crate::plugin::api::events::entity::entity_damage::EntityDamageEvent;
    use crate::plugin::{BoxFuture, EventPriority, EventRwHandler};
    use crate::test_support::{Client, TestResult, server, shutdown};
    use crate::world::scoreboard::{NameTagVisibility, Team};

    const FIRST: Vector3<f64> = Vector3::new(0.5, 100.0, 0.5);
    /// A player here overlaps one at `FIRST`.
    const SECOND: Vector3<f64> = Vector3::new(0.85, 100.0, 0.5);
    /// A cow here overlaps a player at `SECOND` and none at `FIRST`.
    const BESIDE_SECOND: Vector3<f64> = Vector3::new(1.4, 100.0, 0.5);
    /// Out of everybody's reach.
    const FAR: Vector3<f64> = Vector3::new(100.5, 100.0, 0.5);
    /// `max_entity_cramming` that lets a single overlap hurt.
    const ONE_OVERLAP_CRAMS: i64 = 1;
    const NO_CRAMMING: i64 = 0;
    /// Passes to wait for the one-in-four roll of the cramming check.
    const PASSES: usize = 400;

    fn set_cramming(world: &World, max: i64) {
        world.set_game_rule(&GameRule::MaxEntityCramming, GameRuleValue::Int(max));
    }

    fn cow_at(world: &Arc<World>, pos: Vector3<f64>) -> Arc<dyn EntityBase> {
        let cow: Arc<dyn EntityBase> =
            CowEntity::new(Entity::new(world.clone(), pos, &EntityType::COW));
        world.add_entity_silent(cow.clone());
        cow
    }

    /// The velocities, which start from zero again afterwards.
    fn take_velocities(entities: &[&Entity]) -> Vec<Vector3<f64>> {
        entities
            .iter()
            .map(|entity| entity.velocity.swap(Vector3::default()))
            .collect()
    }

    fn one_after_another(players: &[Arc<Player>]) {
        for player in players {
            player.push_entities();
        }
    }

    #[tokio::test]
    async fn a_crowd_is_pushed_like_one_player_after_another() -> TestResult {
        const CROWD: u64 = 40;
        const SQUARE: f64 = 3.0;
        const SEED: u64 = 7;
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load()[0].clone();
        // The cramming check rolls a die, so it is off here.
        set_cramming(&world, NO_CRAMMING);
        let mut rng = StdRng::seed_from_u64(SEED);
        let mut spot = || rng.random_range(0.0..SQUARE);
        let crowd: Vec<Client> = (1..=CROWD)
            .map(|id| Client::join(&server, id, Vector3::new(spot(), FIRST.y, spot())))
            .collect();
        let cow = cow_at(&world, FIRST);
        let players = world.players.load_full();
        let mut bodies: Vec<&Entity> = players.iter().map(|player| player.get_entity()).collect();
        bodies.push(cow.get_entity());

        one_after_another(&players);
        let in_turns = take_velocities(&bodies);
        push_entities(&world, &players, &server);
        let at_once = take_velocities(&bodies);

        assert!(in_turns.iter().any(|v| *v != Vector3::default()));
        assert_eq!(at_once, in_turns);
        drop(crowd);
        shutdown(&server).await;
        Ok(())
    }

    #[tokio::test]
    async fn a_player_killed_by_cramming_is_left_alone_for_the_rest_of_the_pass() -> TestResult {
        const ONE_HIT_LEFT: f32 = 1.0;
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load()[0].clone();
        let first = Client::join(&server, 1, FIRST);
        let second = Client::join(&server, 2, SECOND);
        let players = world.players.load_full();
        let pushed = second.player.get_entity();

        first.player.push_entities();
        let one_push = pushed.velocity.swap(Vector3::default());
        assert_ne!(one_push, Vector3::default());

        set_cramming(&world, ONE_OVERLAP_CRAMS);
        let living = &first.player.living_entity;
        let mut died = false;
        for _ in 0..PASSES {
            living.health.store(ONE_HIT_LEFT);
            living.dead.store(false, Ordering::Relaxed);
            living.hurt_cooldown.store(0, Ordering::Relaxed);
            first.player.set_client_loaded(true);
            first.player.get_entity().velocity.store(Vector3::default());
            pushed.velocity.store(Vector3::default());

            push_entities(&world, &players, &server);
            if living.health.load() <= 0.0 {
                died = true;
                break;
            }
        }
        assert!(died, "cramming never hit in {PASSES} passes");
        // It pushed on its own turn. On the second player's turn it was dead: no pair, so
        // no push back.
        assert_eq!(pushed.velocity.load(), one_push);
        shutdown(&server).await;
        Ok(())
    }

    #[tokio::test]
    async fn a_team_that_never_collides_neither_pushes_nor_is_pushed() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load()[0].clone();
        let first = Client::join(&server, 1, FIRST);
        let second = Client::join(&server, 2, SECOND);
        let players = world.players.load_full();
        let bodies = [first.player.get_entity(), second.player.get_entity()];

        push_entities(&world, &players, &server);
        assert!(
            take_velocities(&bodies)
                .iter()
                .all(|v| *v != Vector3::default())
        );

        world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .add_team(
                &world,
                Team {
                    name: "quiet".to_string(),
                    display_name: TextComponent::text("quiet"),
                    options: 0,
                    nametag_visibility: NameTagVisibility::Always,
                    collision_rule: CollisionRule::Never,
                    color: NamedColor::White,
                    player_prefix: TextComponent::text(""),
                    player_suffix: TextComponent::text(""),
                    players: vec![first.player.gameprofile.name.clone()],
                },
            );
        push_entities(&world, &players, &server);
        assert!(
            take_velocities(&bodies)
                .iter()
                .all(|v| *v == Vector3::default())
        );
        shutdown(&server).await;
        Ok(())
    }

    #[tokio::test]
    async fn a_player_moved_away_after_the_lookup_is_not_pushed() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load()[0].clone();
        let first = Client::join(&server, 1, FIRST);
        let second = Client::join(&server, 2, SECOND);
        let players = world.players.load_full();
        let bodies = [first.player.get_entity(), second.player.get_entity()];

        let found = look_ahead(&world, &players, &server).ok_or("no plugin listens")?;
        assert!(found.pushable.iter().all(|pushable| !pushable.is_empty()));
        // What a command from the console does while the turns are taken.
        bodies[1].set_pos(FAR);
        take_turns(&world, &players, &server, found);

        assert!(
            take_velocities(&bodies)
                .iter()
                .all(|v| *v == Vector3::default())
        );
        shutdown(&server).await;
        Ok(())
    }

    #[tokio::test]
    async fn a_player_who_joined_after_the_lookup_is_pushed() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load()[0].clone();
        let first = Client::join(&server, 1, FIRST);
        let second = Client::join(&server, 2, SECOND);
        let players = world.players.load_full();

        let found = look_ahead(&world, &players, &server).ok_or("no plugin listens")?;
        // Somebody joins inside the second player's box while the turns are taken.
        let third = Client::join(&server, 3, BESIDE_SECOND);
        let bodies = [
            first.player.get_entity(),
            second.player.get_entity(),
            third.player.get_entity(),
        ];
        take_turns(&world, &players, &server, found);
        let at_once = take_velocities(&bodies);

        one_after_another(&players);
        let in_turns = take_velocities(&bodies);
        assert_ne!(in_turns[2], Vector3::default());
        assert_eq!(at_once, in_turns);
        shutdown(&server).await;
        Ok(())
    }

    #[tokio::test]
    async fn a_parrot_shaken_off_by_a_hit_is_pushed_in_the_same_pass() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load()[0].clone();
        let first = Client::join(&server, 1, FIRST);
        let second = Client::join(&server, 2, SECOND);
        let players = world.players.load_full();
        set_cramming(&world, ONE_OVERLAP_CRAMS);
        let living = &first.player.living_entity;
        let full_health = living.get_max_health();
        let bodies = [first.player.get_entity(), second.player.get_entity()];
        first.player.set_client_loaded(true);
        bodies[0].on_ground.store(true, Ordering::Relaxed);

        // The speeds of the players and of the parrot after a pass in which cramming hurt
        // the first player.
        let after_a_hit = |pass: &dyn Fn()| -> Option<Vec<Vector3<f64>>> {
            assert!(first.player.accept_shoulder_parrot(NbtCompound::new()));
            // The parrot may leave the shoulder from now on.
            world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .world_age += SHOULDER_RELEASE_DELAY + 1;
            (0..PASSES).find_map(|_| {
                living.health.store(full_health);
                living.hurt_cooldown.store(0, Ordering::Relaxed);
                take_velocities(&bodies);
                let entities = world.entities.load().len();
                pass();
                let parrot = world.entities.load().get(entities)?.clone();
                let mut speeds = take_velocities(&bodies);
                speeds.push(parrot.get_entity().velocity.load());
                parrot.get_entity().set_pos(FAR);
                Some(speeds)
            })
        };
        let in_turns = after_a_hit(&|| one_after_another(&players));
        let at_once = after_a_hit(&|| push_entities(&world, &players, &server));

        // The parrot left the shoulder on the first turn, inside the second player's box.
        assert!(
            in_turns
                .as_ref()
                .is_some_and(|speeds| speeds.iter().all(|v| *v != Vector3::default())),
            "cramming never hit in {PASSES} passes"
        );
        assert_eq!(at_once, in_turns);
        shutdown(&server).await;
        Ok(())
    }

    /// Stands in for a plugin that moves a cow next to the second player when somebody is
    /// hurt.
    struct MovesCow(Arc<dyn EntityBase>);

    impl EventRwHandler<EntityDamageEvent> for MovesCow {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            _event: &'a mut EntityDamageEvent,
        ) -> BoxFuture<'a, ()> {
            self.0.get_entity().set_pos(BESIDE_SECOND);
            Box::pin(async {})
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn later_turns_see_what_a_plugin_did_during_the_pass() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load()[0].clone();
        let first = Client::join(&server, 1, FIRST);
        let second = Client::join(&server, 2, SECOND);
        let cow = cow_at(&world, FAR);
        let players = world.players.load_full();
        server.plugin_manager.register_blocking(
            Arc::new(MovesCow(cow.clone())),
            EventPriority::Normal,
            None,
        );
        let living = &first.player.living_entity;
        let full_health = living.get_max_health();
        let bodies = [
            first.player.get_entity(),
            second.player.get_entity(),
            cow.get_entity(),
        ];
        first.player.set_client_loaded(true);

        // The speeds after a pass in which cramming hurt the first player.
        let after_a_hit = |pass: &dyn Fn()| -> Option<Vec<Vector3<f64>>> {
            (0..PASSES).find_map(|_| {
                living.health.store(full_health);
                living.hurt_cooldown.store(0, Ordering::Relaxed);
                cow.get_entity().set_pos(FAR);
                take_velocities(&bodies);
                pass();
                let speeds = take_velocities(&bodies);
                (living.health.load() < full_health).then_some(speeds)
            })
        };
        let in_turns = after_a_hit(&|| {
            set_cramming(&world, ONE_OVERLAP_CRAMS);
            one_after_another(&players);
        });
        // With the plugin listening the overlaps are only looked up ahead while cramming
        // is off. Here the game rule is changed once they were.
        let at_once = after_a_hit(&|| {
            set_cramming(&world, NO_CRAMMING);
            let found = look_ahead(&world, &players, &server);
            set_cramming(&world, ONE_OVERLAP_CRAMS);
            if let Some(found) = found {
                take_turns(&world, &players, &server, found);
            }
        });

        // The cow was moved before the second player's turn, which pushed it.
        assert!(
            in_turns
                .as_ref()
                .is_some_and(|speeds| speeds.iter().all(|v| *v != Vector3::default())),
            "cramming never hit in {PASSES} passes"
        );
        assert_eq!(at_once, in_turns);
        shutdown(&server).await;
        Ok(())
    }

    #[tokio::test]
    async fn nothing_is_looked_up_ahead_while_a_hit_would_run_a_plugin() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load()[0].clone();
        let cow = cow_at(&world, FAR);
        let players = world.players.load_full();

        assert!(look_ahead(&world, &players, &server).is_some());
        server.plugin_manager.register_blocking(
            Arc::new(MovesCow(cow)),
            EventPriority::Normal,
            None,
        );
        assert!(look_ahead(&world, &players, &server).is_none());
        set_cramming(&world, NO_CRAMMING);
        assert!(look_ahead(&world, &players, &server).is_some());
        shutdown(&server).await;
        Ok(())
    }
}
