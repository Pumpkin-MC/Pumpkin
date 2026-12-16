use std::sync::Arc;

use pumpkin_data::damage::DamageType;
use pumpkin_util::math::{boundingbox::EntityDimensions, vector3::Vector3};
use uuid::Uuid;

use super::EnderDragonEntity;
use crate::entity::{Entity, EntityBase, living::LivingEntity};

pub struct EnderDragonPart {
    pub entity: Entity,
    index: usize,
}

impl EnderDragonPart {
    // The client assigns consecutive IDs in head, neck, body, tail, wing order.
    const SIZES: [(f32, f32); 8] = [
        (1.0, 1.0),
        (3.0, 3.0),
        (5.0, 3.0),
        (2.0, 2.0),
        (2.0, 2.0),
        (2.0, 2.0),
        (4.0, 2.0),
        (4.0, 2.0),
    ];
    pub(crate) const COUNT: i32 = Self::SIZES.len() as i32;

    pub(super) fn create(parent: &Entity) -> Vec<Arc<Self>> {
        Self::SIZES
            .into_iter()
            .enumerate()
            .map(|(index, (width, height))| {
                let mut entity = Entity::from_uuid_with_id(
                    parent.entity_id.wrapping_add(index as i32 + 1),
                    Uuid::new_v4(),
                    parent.world.load_full(),
                    parent.pos.load(),
                    parent.entity_type,
                );
                entity.part_of = Some(parent.entity_id);
                entity.set_default_dimensions(EntityDimensions::new(width, height, 0.85 * height));
                Arc::new(Self { entity, index })
            })
            .collect()
    }
}

impl EntityBase for EnderDragonPart {
    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        if self.is_invulnerable_to(&damage_type, source, cause) {
            return false;
        }
        let Some(parent) = self.entity.parent_entity() else {
            return false;
        };
        parent
            .cast_any()
            .downcast_ref::<EnderDragonEntity>()
            .is_some_and(|dragon| {
                dragon.hurt_part(self.index, amount, damage_type, position, source, cause)
            })
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn can_hit(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{ai::test_support, projectile::owner::ProjectileOwner};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::boundingbox::BoundingBox;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dragon_tail_outside_parent_box_tracks_parent_lifetime()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let dragon = EnderDragonEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 96.0, 0.0),
            &EntityType::ENDER_DRAGON,
        ));
        let parent = dragon.get_entity();
        assert!(world.spawn_entity(dragon.clone()));
        let tail_id = parent.entity_id + 6;
        let tail = world.get_entity_or_part(tail_id).ok_or("missing tail")?;
        assert!(world.get_entity_by_id(tail_id).is_none());
        let owner = ProjectileOwner::new(Some(parent));
        assert!(!owner.can_hit(&world, tail.get_entity()));

        dragon.tick_parts();
        let tip = BoundingBox::new(Vector3::new(-0.1, 98.0, 8.1), Vector3::new(0.1, 98.1, 8.2));
        let hits = world.get_entities_at_box(&tip);
        assert_eq!(hits.len(), 1);
        assert!(Arc::ptr_eq(&hits[0], &tail));
        let spectator = server
            .spawn_simulated_player(
                &world,
                "Spectator",
                parent.pos.load(),
                pumpkin_util::GameMode::Spectator,
            )
            .await?;
        let player = spectator.player();
        player.set_camera_entity_id(tail_id);
        player.tick(&server);
        assert_eq!(player.get_camera_entity_id(), tail_id);
        assert_eq!(player.position(), tail.get_entity().pos.load());

        world.remove_entity(dragon.as_ref());
        player.tick(&server);
        assert_eq!(player.get_camera_entity_id(), player.entity_id());
        assert!(world.get_entity_or_part(tail_id).is_none());
        assert!(world.get_entities_at_box(&tip).is_empty());
        server.shutdown().await;
        Ok(())
    }
}
