use super::{EnderDragonEntity, EnderDragonPhase, Phase};
use std::sync::{Arc, PoisonError, atomic::Ordering};

use pumpkin_data::entity::EntityType;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::entity::{Entity, EntityBase, area_effect_cloud::AreaEffectCloudEntity};

const FLAME_DURATION: i32 = 200;
const SITTING_FLAME_ATTACKS_COUNT: i32 = 4;
const WARMUP_TIME: i32 = 10;
const FLAME_RADIUS: f32 = 5.0;

impl Phase {
    pub(super) fn breathe(&self, dragon: &EnderDragonEntity) {
        let ticks = self.ticks.fetch_add(1, Ordering::Relaxed) + 1;
        if ticks >= FLAME_DURATION {
            let count = dragon.phase_manager.flame_count.load(Ordering::Relaxed);
            dragon.set_phase(if count >= SITTING_FLAME_ATTACKS_COUNT {
                EnderDragonPhase::TakingOff
            } else {
                EnderDragonPhase::SitScanning
            });
        } else if ticks == WARMUP_TIME {
            dragon.spawn_flame();
        }
    }
}

impl EnderDragonEntity {
    fn spawn_flame(&self) {
        let entity = self.get_entity();
        let world = entity.world.load();
        let pos = entity.pos.load();
        let head = &self.parts[0].entity;
        let head_pos = head.pos.load();
        let look = Vector3::new(head_pos.x - pos.x, 0.0, head_pos.z - pos.z).normalize();
        let x = head_pos.x + look.x * f64::from(FLAME_RADIUS) / 2.0;
        let z = head_pos.z + look.z * f64::from(FLAME_RADIUS) / 2.0;
        let initial_y = head_pos.y + f64::from(head.height()) * 0.5;
        let mut y = initial_y;
        while world
            .get_block_state(&BlockPos::containing(x, y, z))
            .is_air()
        {
            y -= 1.0;
            if y < 0.0 {
                y = initial_y;
                break;
            }
        }
        let start = Vector3::new(x, y.floor() + 1.0, z);
        let cloud = Entity::new(world.clone(), start, &EntityType::AREA_EFFECT_CLOUD);
        let flame =
            AreaEffectCloudEntity::create_dragon_flame(cloud, entity, FLAME_DURATION, FLAME_RADIUS);
        *self
            .phase_manager
            .flame
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::downgrade(&flame));
        world.spawn_entity(flame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_nbt::compound::NbtCompound;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn perched_flames_warm_up_and_end_on_takeoff() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = Vector3::new(0.0, 80.0, 0.0);
        let dragon =
            EnderDragonEntity::new(Entity::new(world.clone(), pos, &EntityType::ENDER_DRAGON));
        assert!(world.add_entity_silent(dragon.clone()));
        let cloud = || {
            world
                .entities
                .load()
                .iter()
                .find(|e| e.get_entity().entity_type == &EntityType::AREA_EFFECT_CLOUD)
                .cloned()
        };
        let phase = dragon
            .phase_manager
            .get_phase(EnderDragonPhase::SitBreathing);
        for cycle in 1..=4 {
            dragon.set_phase(EnderDragonPhase::SitBreathing);
            for _ in 0..9 {
                phase.tick(&dragon);
            }
            assert!(cloud().is_none());
            phase.tick(&dragon);
            let flame = cloud().ok_or("missing flame after warmup")?;
            if cycle == 1 {
                let mut saved = NbtCompound::new();
                flame.write_custom_nbt(&mut saved);
                let restored = AreaEffectCloudEntity::new(Entity::new(
                    world.clone(),
                    pos,
                    &EntityType::AREA_EFFECT_CLOUD,
                ));
                restored.read_custom_nbt(&saved);
                let mut reloaded = NbtCompound::new();
                restored.write_custom_nbt(&mut reloaded);
                assert_eq!(
                    reloaded.get_uuid("Owner"),
                    Some(dragon.get_entity().entity_uuid)
                );
                assert_eq!(reloaded.get_float("RadiusPerTick"), Some(0.0));
                assert_eq!(reloaded.get_float("Radius"), Some(5.0));
                assert_eq!(
                    reloaded.get("potion_contents"),
                    saved.get("potion_contents")
                );
            }
            for _ in 10..199 {
                phase.tick(&dragon);
            }
            assert!(!flame.get_entity().is_removed());
            phase.tick(&dragon);
            assert!(flame.get_entity().is_removed());
            assert_eq!(
                dragon.current_phase(),
                if cycle < 4 {
                    EnderDragonPhase::SitScanning
                } else {
                    EnderDragonPhase::TakingOff
                }
            );
        }
        server.shutdown().await;
        Ok(())
    }
}
