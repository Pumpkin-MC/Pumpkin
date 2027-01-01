mod context;
pub use context::MatchesPlayerCondition;
pub(crate) use context::{
    DamageEventContext, matches_block, matches_block_location, matches_block_properties,
    matches_distance, matches_event_entity, matches_event_entity_at, matches_location,
};

use std::sync::Arc;

use pumpkin_data::{
    data_component_impl::EquipmentSlot,
    tag::{self, RegistryKey, Taggable},
};
use pumpkin_util::math::{boundingbox::BoundingBox, vector3::Vector3};

use crate::entity::{EntityBase, living::LivingEntity, player::Player};

pub use pumpkin_data::advancement_condition::*;

#[cfg(test)]
pub(crate) fn matches_entity_predicate(
    predicate: &ContextEntity,
    player: &Player,
    subject: &dyn EntityBase,
) -> bool {
    matches_entity_predicate_at(predicate, subject, player.position(), None)
}

pub(crate) fn matches_entity_predicate_at(
    predicate: &ContextEntity,
    subject: &dyn EntityBase,
    origin: Vector3<f64>,
    snapshot: Option<&crate::world::loot::EntityPredicateSnapshot>,
) -> bool {
    let world = subject.get_entity().world.load();
    crate::entity::predicate::execution::matches_entity_with_snapshot(
        predicate,
        subject,
        &world,
        Some(origin),
        snapshot,
    )
}

pub trait LiveEntityPredicate {
    fn matches_entity(&self, entity: &dyn EntityBase, origin: Vector3<f64>) -> bool;
}

impl LiveEntityPredicate for EntityPredicate {
    /// Every condition of the predicate against a live entity, with distances measured from
    /// `origin`.
    fn matches_entity(&self, entity: &dyn EntityBase, origin: Vector3<f64>) -> bool {
        let base = entity.get_entity();
        if !self
            .all_of
            .iter()
            .all(|term| term.matches_entity(entity, origin))
            || self
                .any_of
                .as_ref()
                .is_some_and(|terms| !terms.iter().any(|term| term.matches_entity(entity, origin)))
        {
            return false;
        }
        if let Some(types) = &self.entity_type
            && !types.matches(RegistryKey::EntityType, base.entity_type.resource_name)
        {
            return false;
        }
        let pos = base.pos.load();
        let (dx, dy, dz) = (pos.x - origin.x, pos.y - origin.y, pos.z - origin.z);
        if let Some(bounds) = &self.distance_horizontal
            && !bounds.matches(dx.hypot(dz))
        {
            return false;
        }
        if let Some(bounds) = &self.distance_absolute
            && !bounds.matches((dx * dx + dy * dy + dz * dz).sqrt())
        {
            return false;
        }
        let living = entity.get_living_entity();
        if let Some(expected_baby) = self.is_baby
            && living.map(LivingEntity::is_baby) != Some(expected_baby)
        {
            return false;
        }
        let vehicle = base.get_vehicle();
        if let Some(types) = &self.vehicle_type
            && !vehicle.as_ref().is_some_and(|vehicle| {
                types.matches(
                    RegistryKey::EntityType,
                    vehicle.get_entity().entity_type.resource_name,
                )
            })
        {
            return false;
        }
        if let Some(types) = &self.passenger_type
            && !vehicle.as_ref().is_some_and(|vehicle| {
                vehicle
                    .get_entity()
                    .passengers
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .any(|passenger| {
                        types.matches(
                            RegistryKey::EntityType,
                            passenger.get_entity().entity_type.resource_name,
                        )
                    })
            })
        {
            return false;
        }
        if let Some(block) = &self.stepping_on {
            let stepping = base.world.load().get_block(&base.get_on_pos());
            if !matches_tag_or_id(RegistryKey::Block, block, stepping.name) {
                return false;
            }
        }
        if !matches_equipment(self, living) {
            return false;
        }
        if let Some(types) = &self.looking_at {
            let Some(looked_at) = entity.get_player().and_then(looking_at) else {
                return false;
            };
            if !types.matches(
                RegistryKey::EntityType,
                looked_at.get_entity().entity_type.resource_name,
            ) {
                return false;
            }
        }
        true
    }
}

fn matches_equipment(predicate: &EntityPredicate, living: Option<&LivingEntity>) -> bool {
    if predicate.feet_item.is_none() && predicate.safe_armor_disallowed != Some(true) {
        return true;
    }
    let Some(living) = living else {
        return false;
    };
    let equipment = living
        .entity_equipment
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(items) = &predicate.feet_item
        && !items.matches(
            RegistryKey::Item,
            equipment.get(&EquipmentSlot::FEET).item.registry_key,
        )
    {
        return false;
    }
    predicate.safe_armor_disallowed != Some(true)
        || ![
            EquipmentSlot::HEAD,
            EquipmentSlot::CHEST,
            EquipmentSlot::LEGS,
            EquipmentSlot::FEET,
        ]
        .iter()
        .any(|slot| {
            equipment
                .get(slot)
                .item
                .has_tag(&tag::Item::MINECRAFT_PIGLIN_SAFE_ARMOR)
        })
}

/// The entity in the player's crosshair within 100 blocks, while the player can see it.
fn looking_at(player: &Player) -> Option<Arc<dyn EntityBase>> {
    const LOOK_RANGE: f64 = 100.0;
    let entity = player.get_entity();
    let eye = entity.get_eye_pos();
    let view = entity.rotation();
    let end = Vector3::new(
        f64::from(view.x).mul_add(LOOK_RANGE, eye.x),
        f64::from(view.y).mul_add(LOOK_RANGE, eye.y),
        f64::from(view.z).mul_add(LOOK_RANGE, eye.z),
    );
    let search = BoundingBox::new(
        Vector3::new(eye.x.min(end.x), eye.y.min(end.y), eye.z.min(end.z)),
        Vector3::new(eye.x.max(end.x), eye.y.max(end.y), eye.z.max(end.z)),
    )
    .expand_all(1.0);
    entity
        .world
        .load()
        .get_all_at_box(&search)
        .into_iter()
        .filter(|candidate| {
            candidate.get_entity().entity_id != entity.entity_id && !candidate.is_spectator()
        })
        .filter_map(|candidate| {
            let hit = candidate.get_entity().bounding_box.load().clip(eye, end)?;
            Some((eye.squared_distance_to_vec(&hit), candidate))
        })
        .min_by(|(a, _), (b, _)| a.total_cmp(b))
        .map(|(_, candidate)| candidate)
        .filter(|candidate| entity.has_line_of_sight(candidate.get_entity()))
}
