use std::sync::Arc;

use super::super::BrainTick;
use super::super::memory::{MemoryStatus, types};
use super::OneShot;
use crate::entity::EntityBase;
use crate::plugin::api::events::entity::entity_target::TargetReason;

/// Sets the attack target from `target_finder` while `can_attack` holds.
#[must_use]
pub fn create(
    can_attack: impl Fn(&BrainTick<'_>) -> bool + Send + Sync + 'static,
    target_finder: impl Fn(&BrainTick<'_>) -> Option<Arc<dyn EntityBase>> + Send + Sync + 'static,
) -> OneShot {
    create_with(can_attack, move |tick| target_finder(tick), None)
}

/// Starts an attack through the plugin event for mobs whose target is owned by the brain.
/// The mob must opt into Brain-owned targets. This bypasses `Mob::apply_mob_target`.
#[must_use]
pub fn create_with_reason(
    can_attack: impl Fn(&BrainTick<'_>) -> bool + Send + Sync + 'static,
    target_finder: impl Fn(&BrainTick<'_>) -> Option<Arc<dyn EntityBase>> + Send + Sync + 'static,
    reason: fn(&dyn EntityBase) -> TargetReason,
) -> OneShot {
    create_with(can_attack, move |tick| target_finder(tick), Some(reason))
}

/// Variant of [`create_with_reason`] for finders that update Brain state (such as cooldowns).
#[must_use]
pub fn create_with_mut_finder_and_reason(
    can_attack: impl Fn(&BrainTick<'_>) -> bool + Send + Sync + 'static,
    target_finder: impl Fn(&mut BrainTick<'_>) -> Option<Arc<dyn EntityBase>> + Send + Sync + 'static,
    reason: fn(&dyn EntityBase) -> TargetReason,
) -> OneShot {
    create_with(can_attack, target_finder, Some(reason))
}

fn create_with(
    can_attack: impl Fn(&BrainTick<'_>) -> bool + Send + Sync + 'static,
    target_finder: impl Fn(&mut BrainTick<'_>) -> Option<Arc<dyn EntityBase>> + Send + Sync + 'static,
    reason: Option<fn(&dyn EntityBase) -> TargetReason>,
) -> OneShot {
    from_finder(move |tick| {
        if !can_attack(tick) {
            return None;
        }
        let target = target_finder(tick).filter(|target| tick.mob.can_attack(target.as_ref()))?;
        let reason = reason.map(|reason| reason(target.as_ref()));
        Some((target, reason))
    })
}

/// Let a finder supply the acquisition reason and back off repeated plugin vetoes.
#[must_use]
pub(crate) fn create_with_retry(
    target_finder: impl Fn(&BrainTick<'_>) -> Option<(Arc<dyn EntityBase>, TargetReason)>
    + Send
    + Sync
    + 'static,
    retry_ticks: i32,
) -> OneShot {
    let mut last_attempt = None;
    from_finder(move |tick| {
        let Some((target, reason)) =
            target_finder(tick).filter(|(target, _)| tick.mob.can_attack(target.as_ref()))
        else {
            last_attempt = None;
            return None;
        };
        // An approved change advances the revision. Retry a veto after the cooldown or a new hit.
        let attempt = (
            target.get_entity().entity_id,
            reason,
            tick.state.attack_target_revision(),
            tick.mob
                .get_mob_entity()
                .living_entity
                .get_last_hurt_by_mob_timestamp(),
        );
        if last_attempt
            .is_some_and(|(previous, retry_at)| previous == attempt && tick.time < retry_at)
        {
            return None;
        }
        last_attempt = Some((attempt, tick.time + i64::from(retry_ticks)));
        Some((target, Some(reason)))
    })
}

fn from_finder(
    mut target_finder: impl FnMut(
        &mut BrainTick<'_>,
    ) -> Option<(Arc<dyn EntityBase>, Option<TargetReason>)>
    + Send
    + Sync
    + 'static,
) -> OneShot {
    OneShot::new(
        "StartAttacking",
        vec![
            (types::ATTACK_TARGET.id(), MemoryStatus::ValueAbsent),
            (
                types::CANT_REACH_WALK_TARGET_SINCE.id(),
                MemoryStatus::Registered,
            ),
        ],
        move |tick| {
            let Some((target, reason)) = target_finder(tick) else {
                return false;
            };
            if let Some(reason) = reason {
                let proposed_id = target.get_entity().entity_id;
                tick.defer_target_change(Some(target), reason, move |tick, target| {
                    if tick.state.has_memory_value(types::ATTACK_TARGET.id()) {
                        return;
                    }
                    tick.state.attack_target_is_plugin_override = target
                        .as_ref()
                        .is_some_and(|chosen| chosen.get_entity().entity_id != proposed_id);
                    if target.is_some() {
                        tick.state.erase(types::CANT_REACH_WALK_TARGET_SINCE.id());
                    }
                    tick.state.set_optional(types::ATTACK_TARGET, target);
                });
            } else {
                tick.state.attack_target_is_plugin_override = false;
                tick.state.set(types::ATTACK_TARGET, target);
                tick.state.erase(types::CANT_REACH_WALK_TARGET_SINCE.id());
            }
            true
        },
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use pumpkin_data::entity::EntityType;
    use pumpkin_data::environment_attribute::Activity;
    use pumpkin_util::math::vector3::Vector3;

    use super::*;
    use crate::entity::Entity;
    use crate::entity::ai::brain::Brain;
    use crate::entity::ai::brain::activity::ActivityData;
    use crate::entity::ai::test_support::world;
    use crate::entity::passive::cow::CowEntity;
    use crate::world::World;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn cow(world: &Arc<World>, x: f64) -> Arc<CowEntity> {
        CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(x, 64.0, 0.0),
            &EntityType::COW,
        ))
    }

    fn brain_with(
        finder: impl Fn(&BrainTick<'_>) -> Option<Arc<dyn EntityBase>> + Send + Sync + 'static,
    ) -> Brain {
        let mut brain = Brain::default();
        brain.add_activity(ActivityData::with_priority_start(
            Activity::Core,
            0,
            vec![Box::new(create(|_| true, finder))],
        ));
        brain
    }

    #[tokio::test]
    async fn takes_the_found_target_only_when_it_may_be_attacked() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let body = cow(&world, 0.0);
        let prey = cow(&world, 2.0);
        let offered: Arc<std::sync::Mutex<Option<Arc<dyn EntityBase>>>> = Arc::default();
        let finder_offer = offered.clone();
        let mut brain = brain_with(move |_| {
            finder_offer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        });
        brain.set(types::CANT_REACH_WALK_TARGET_SINCE, 5);

        brain.tick(&world, &*body, 1);
        let nothing_offered = brain.has_memory_value(types::ATTACK_TARGET.id());

        prey.get_entity()
            .invulnerable
            .store(true, Ordering::Relaxed);
        *offered
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(prey.clone());
        brain.tick(&world, &*body, 2);
        let refused = brain.has_memory_value(types::ATTACK_TARGET.id());
        let kept_the_mark = brain.has_memory_value(types::CANT_REACH_WALK_TARGET_SINCE.id());

        prey.get_entity()
            .invulnerable
            .store(false, Ordering::Relaxed);
        brain.tick(&world, &*body, 3);
        let target = brain
            .get(types::ATTACK_TARGET)
            .map(|target| target.get_entity().entity_id);
        let cleared_the_mark = !brain.has_memory_value(types::CANT_REACH_WALK_TARGET_SINCE.id());
        world.level.shutdown().await;

        assert!(!nothing_offered);
        assert!(!refused);
        assert!(kept_the_mark);
        assert_eq!(target, Some(prey.get_entity().entity_id));
        assert!(cleared_the_mark);
        Ok(())
    }
}
