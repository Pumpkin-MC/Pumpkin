use uuid::Uuid;

use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::effects::MobEffect;
use crate::entity::living::LivingEntity;
use crate::entity::mob::slime::SlimeEntity;
use crate::entity::r#type::from_type;

pub struct OozingMobEffect;

impl OozingMobEffect {
    pub const RADIUS_TO_CHECK_SLIMES: f64 = 2.0;
    pub const SLIME_SIZE: i32 = 2;
    pub const SPAWNED_COUNT: i32 = 2;
    /// Height above the dead mob's feet the slimes spawn at.
    const SPAWN_Y_OFFSET: f64 = 0.5;

    /// Vanilla `numberOfSlimesToSpawn`: the request, capped so the slimes around the mob stay
    /// within `max_entity_cramming`. `nearby_slimes` counts up to the given number of slimes.
    #[must_use]
    pub fn number_of_slimes_to_spawn(
        max_entity_cramming: i32,
        nearby_slimes: impl FnOnce(i32) -> i32,
        number_requested: i32,
    ) -> i32 {
        if max_entity_cramming < 1 {
            return number_requested;
        }
        let max_count = (max_entity_cramming - nearby_slimes(max_entity_cramming)).max(0);
        number_requested.clamp(0, max_count)
    }
}

/// Slimes other than `living` within `RADIUS_TO_CHECK_SLIMES` of its box, up to `max_results`.
fn count_nearby_slimes(living: &LivingEntity, max_results: i32) -> i32 {
    let world = living.entity.world.load();
    let area = living
        .entity
        .bounding_box
        .load()
        .expand_all(OozingMobEffect::RADIUS_TO_CHECK_SLIMES);
    let count = world
        .get_entities_of_type_at_box(&area, |entity_type| entity_type == &EntityType::SLIME)
        .iter()
        .filter(|slime| slime.get_entity().entity_id != living.entity.entity_id)
        .take(usize::try_from(max_results).unwrap_or(0))
        .count();
    i32::try_from(count).unwrap_or(i32::MAX)
}

impl MobEffect for OozingMobEffect {
    fn on_mob_death(&self, living: &LivingEntity, _amplifier: u8, _damage_type: &DamageType) {
        // Slimes are immune
        if living.entity.entity_type == &EntityType::SLIME {
            return;
        }

        let world = living.entity.world.load();
        let max_entity_cramming = world.level_info.load().game_rules.max_entity_cramming;
        let count = Self::number_of_slimes_to_spawn(
            i32::try_from(max_entity_cramming).unwrap_or(i32::MAX),
            |max_results| count_nearby_slimes(living, max_results),
            Self::SPAWNED_COUNT,
        );

        let pos = living.entity.pos.load();
        let spawn_pos = Vector3::new(pos.x, pos.y + Self::SPAWN_Y_OFFSET, pos.z);

        for _ in 0..count {
            let entity_arc = from_type(&EntityType::SLIME, spawn_pos, &world, Uuid::new_v4());
            let entity = entity_arc.get_entity();
            entity.set_pos(spawn_pos);
            entity.yaw.store(rand::random::<f32>() * 360.0);
            entity.pitch.store(0.0);

            if let Some(slime) = entity_arc.cast_any().downcast_ref::<SlimeEntity>() {
                slime.set_size(Self::SLIME_SIZE, true);
            }

            world.spawn_entity(entity_arc);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OozingMobEffect;

    #[test]
    fn slime_count_is_capped_by_entity_cramming() {
        fn spawn(max_entity_cramming: i32, nearby: i32) -> i32 {
            OozingMobEffect::number_of_slimes_to_spawn(
                max_entity_cramming,
                |max_results| nearby.min(max_results),
                OozingMobEffect::SPAWNED_COUNT,
            )
        }
        // Cramming off: always the request.
        assert_eq!(spawn(0, 100), 2);
        assert_eq!(spawn(24, 0), 2);
        assert_eq!(spawn(24, 23), 1);
        assert_eq!(spawn(24, 30), 0);
        assert_eq!(spawn(1, 5), 0);
    }
}
