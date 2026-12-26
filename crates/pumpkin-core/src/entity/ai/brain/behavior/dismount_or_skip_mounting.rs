use std::sync::Arc;

use super::super::BrainTick;
use super::super::memory::{MemoryStatus, types};
use super::OneShot;
use crate::entity::EntityBase;

fn is_vehicle_valid(body: &dyn EntityBase, vehicle: &dyn EntityBase, max_dist_sq: f64) -> bool {
    let body_entity = body.get_entity();
    let vehicle_entity = vehicle.get_entity();
    vehicle_entity.is_alive()
        && vehicle_entity
            .pos
            .load()
            .squared_distance_to_vec(&body_entity.pos.load())
            < max_dist_sq
        && Arc::ptr_eq(
            &vehicle_entity.world.load_full(),
            &body_entity.world.load_full(),
        )
}

#[must_use]
pub fn create(
    max_walk_dist_to_ride_target: i32,
    dont_ride_if: impl Fn(&BrainTick<'_>, &Arc<dyn EntityBase>) -> bool + Send + Sync + 'static,
) -> OneShot {
    let max_dist_sq = f64::from(max_walk_dist_to_ride_target * max_walk_dist_to_ride_target);
    OneShot::new(
        "DismountOrSkipMounting",
        vec![(types::RIDE_TARGET.id(), MemoryStatus::Registered)],
        move |tick| {
            let current_vehicle = tick.mob.get_entity().get_vehicle();
            let is_mounted = current_vehicle.is_some();
            let possible_vehicle = tick.state.get(types::RIDE_TARGET).cloned();
            if !is_mounted && possible_vehicle.is_none() {
                return false;
            }
            let Some(vehicle) = current_vehicle.or(possible_vehicle) else {
                return false;
            };
            if !is_vehicle_valid(tick.mob, vehicle.as_ref(), max_dist_sq)
                || dont_ride_if(tick, &vehicle)
            {
                if is_mounted {
                    // `stop_riding()` fires dismount events while plugins may access the Brain.
                    tick.defer_with_update(
                        |mob| mob.get_entity().stop_riding(),
                        |tick, dismounted| {
                            if dismounted {
                                tick.state.erase(types::RIDE_TARGET.id());
                            }
                        },
                    );
                } else {
                    tick.state.erase(types::RIDE_TARGET.id());
                }
                return true;
            }
            false
        },
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::entity::EntityType;
    use pumpkin_data::environment_attribute::Activity;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::chunk::ChunkData;

    use super::*;
    use crate::entity::Entity;
    use crate::entity::ai::brain::Brain;
    use crate::entity::ai::brain::activity::ActivityData;
    use crate::entity::ai::test_support::server;
    use crate::entity::mob::piglin::PiglinEntity;
    use crate::entity::passive::cow::CowEntity;
    use crate::plugin::{
        BoxFuture, EventRwHandler,
        api::events::{EventPriority, entity::entity_dismount::EntityDismountEvent},
    };
    use crate::server::Server;

    struct CancelDismount {
        cancel: Arc<AtomicBool>,
        rider: Arc<PiglinEntity>,
    }

    impl EventRwHandler<EntityDismountEvent> for CancelDismount {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityDismountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                // Reading the rider's Brain inside the event must not deadlock.
                assert!(
                    self.rider
                        .mob_entity
                        .with_brain(self.rider.as_ref(), |brain| {
                            brain.has_memory_value(types::RIDE_TARGET.id())
                        })
                );
                if self.cancel.load(Ordering::Relaxed) {
                    event.cancelled = true;
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_dismount_keeps_ride_target_and_retries()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let rider = PiglinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIGLIN,
        ));
        let vehicle = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        assert!(world.spawn_entity(rider.clone()));
        assert!(world.spawn_entity(vehicle.clone()));
        assert!(
            vehicle
                .get_entity()
                .add_passenger(vehicle.clone(), rider.clone())
        );

        let cancel = Arc::new(AtomicBool::new(true));
        srv.plugin_manager.register_blocking(
            Arc::new(CancelDismount {
                cancel: Arc::clone(&cancel),
                rider: Arc::clone(&rider),
            }),
            EventPriority::Highest,
            None,
        );

        let mut brain = Brain::default();
        brain.add_activity(ActivityData::with_priority_start(
            Activity::Core,
            0,
            vec![Box::new(create(8, |_, _| true))],
        ));
        brain.set(types::RIDE_TARGET, vehicle.clone());
        rider.mob_entity.set_brain(brain);

        rider.mob_entity.tick_brain(rider.as_ref());
        assert!(rider.get_entity().has_vehicle());
        assert!(rider.mob_entity.with_brain(rider.as_ref(), |b| {
            b.has_memory_value(types::RIDE_TARGET.id())
        }));

        cancel.store(false, Ordering::Relaxed);
        rider.mob_entity.tick_brain(rider.as_ref());
        assert!(!rider.get_entity().has_vehicle());
        assert!(!rider.mob_entity.with_brain(rider.as_ref(), |b| {
            b.has_memory_value(types::RIDE_TARGET.id())
        }));

        srv.shutdown().await;
        Ok(())
    }
}
