use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Weak};

use pumpkin_data::BlockState;
use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::sound::Sound;
use pumpkin_util::math::position::BlockPos;

use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::mob::spawn::SpawnRuleLevel;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        look_around::RandomLookAroundGoal, look_at_entity::LookAtEntityGoal,
        melee_attack::MeleeAttackGoal, revenge::RevengeGoal, swim::SwimGoal,
        wander_around::WanderAroundGoal,
    },
    mob::{Mob, MobEntity},
};

const SILVERFISH_HUNTS: &[Hunt] = &[Hunt::new(2, TargetMatch::Type(&EntityType::PLAYER), true)];

pub struct SilverfishEntity {
    pub entity: Arc<MobEntity>,
    wake_up_friends_ticks: AtomicI32,
}

impl SilverfishEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let entity = Arc::new(MobEntity::new(entity));
        let silverfish = Self {
            entity,
            wake_up_friends_ticks: AtomicI32::new(0),
        };
        let mob_arc = Arc::new(silverfish);
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            let goal_selector = &mob_arc.entity.goals_selector;
            let target_selector = &mob_arc.entity.target_selector;

            goal_selector.add_goal(0, Box::new(SwimGoal::default()));
            goal_selector.add_goal(4, Box::new(MeleeAttackGoal::new(1.0, false)));
            goal_selector.add_goal(5, Box::new(WanderAroundGoal::new(1.0)));
            goal_selector.add_goal(
                8,
                LookAtEntityGoal::with_default(mob_weak, &EntityType::PLAYER, 8.0),
            );
            goal_selector.add_goal(8, Box::new(RandomLookAroundGoal::default()));

            target_selector.add_goal(1, Box::new(RevengeGoal::new(true).alerting_others()));
            hunting::apply(target_selector, &mob_arc.entity, SILVERFISH_HUNTS);
        };

        mob_arc
    }
}

impl Mob for SilverfishEntity {
    fn get_walk_target_value_in(
        &self,
        pos: &pumpkin_util::math::position::BlockPos,
        level: &dyn SpawnRuleLevel,
    ) -> f32 {
        let below = level.get_block(&pos.down());
        if pumpkin_data::Block::from_name(&format!("infested_{}", below.name)).is_some() {
            10.0
        } else {
            crate::entity::mob::monster_walk_target_value(level, pos)
        }
    }

    fn do_hurt_target(&self, target: &dyn EntityBase) -> bool {
        self.entity.try_attack(self, target)
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntitySilverfishStep, 0.15, 1.0);
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.entity
    }

    fn mob_tick(&self, _caller: &dyn EntityBase) {
        let entity = &self.entity.living_entity.entity;
        entity.body_yaw.store(entity.yaw.load());
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        let ticks = self.wake_up_friends_ticks.load(Ordering::Relaxed);
        if ticks > 0 {
            self.wake_up_friends_ticks
                .store(ticks - 1, Ordering::Relaxed);
        }
    }

    fn on_damage(&self, _damage_type: DamageType, _source: Option<&dyn EntityBase>) {
        if self.wake_up_friends_ticks.load(Ordering::Relaxed) == 0 {
            self.wake_up_friends_ticks.store(20, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_util::math::vector3::Vector3;

    #[tokio::test]
    async fn looking_to_the_side_continues_across_ticks() -> Result<(), Box<dyn std::error::Error>>
    {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let silverfish = SilverfishEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::SILVERFISH,
        ));
        let entity = &silverfish.entity.living_entity.entity;
        entity.yaw.store(5.0);
        {
            let mut look = silverfish
                .entity
                .look_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            look.look_at_with_range(-1.0, entity.get_eye_y(), 0.0, 10.0, 10.0);
            for _ in 0..2 {
                silverfish.mob_tick(silverfish.as_ref());
                look.tick(silverfish.as_ref());
            }
        }
        assert_eq!(entity.body_yaw.load().to_bits(), 5.0f32.to_bits());
        assert_eq!(entity.head_yaw.load().to_bits(), 20.0f32.to_bits());

        world.level.shutdown().await;
        Ok(())
    }
}
