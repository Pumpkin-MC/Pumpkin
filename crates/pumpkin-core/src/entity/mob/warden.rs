use std::sync::{
    Arc, Weak,
    atomic::{AtomicI32, Ordering},
};

use pumpkin_data::BlockState;
use pumpkin_data::{
    effect::StatusEffect,
    entity::{EntityPose, EntityType},
    potion::Effect,
    sound::{Sound, SoundCategory},
};
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::effect::add_effect_to_players_around;
use crate::entity::mob::spawn::SpawnRuleLevel;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        Controls, Goal, active_target::ActiveTargetGoal, look_around::RandomLookAroundGoal,
        look_at_entity::LookAtEntityGoal, melee_attack::MeleeAttackGoal, swim::SwimGoal,
        wander_around::WanderAroundGoal,
    },
    mob::{Mob, MobEntity},
};
use crate::world::World;

const EMERGE_DURATION: i32 = 134;
const EMERGE_EXIT_RETRY_TICKS: i32 = 10;
const DARKNESS_DISPLAY_LIMIT: i32 = 200;
const DARKNESS_DURATION: i32 = 260;
const DARKNESS_RADIUS: f64 = 20.0;
const DARKNESS_INTERVAL: i32 = 120;

pub struct WardenEntity {
    pub mob_entity: MobEntity,
    emerge_ticks: Arc<AtomicI32>,
}

struct WardenBehavior;

impl crate::entity::EntityBehavior for WardenBehavior {
    fn can_ride(&self) -> bool {
        false
    }
}

struct EmergeGoal {
    emerge_ticks: Arc<AtomicI32>,
}

impl Goal for EmergeGoal {
    fn can_start(&mut self, _mob: &dyn Mob) -> bool {
        self.emerge_ticks.load(Ordering::Relaxed) > 0
    }

    fn start(&mut self, mob: &dyn Mob) {
        mob.get_mob_entity().steered().navigator().stop();
    }

    fn stop(&mut self, mob: &dyn Mob) {
        let entity = &mob.get_mob_entity().living_entity.entity;
        if entity.pose.load() == EntityPose::Emerging {
            entity.set_pose(EntityPose::Standing);
            if entity.pose.load() == EntityPose::Emerging {
                // A plugin vetoed standing. Delay the next exit attempt without replaying emergence.
                self.emerge_ticks
                    .store(EMERGE_EXIT_RETRY_TICKS, Ordering::Relaxed);
            } else {
                entity.data.store(0, Ordering::Relaxed);
            }
        }
    }

    fn tick(&mut self, _mob: &dyn Mob) {
        self.emerge_ticks.fetch_sub(1, Ordering::Relaxed);
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn can_stop(&self) -> bool {
        false
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK | Controls::JUMP | Controls::TARGET
    }
}

impl WardenEntity {
    pub fn new(mut entity: Entity) -> Arc<Self> {
        entity.behavior = Some(Arc::new(WardenBehavior));
        let mob_entity = MobEntity::new(entity);
        let emerge_ticks = Arc::new(AtomicI32::new(0));
        let warden = Self {
            mob_entity,
            emerge_ticks: emerge_ticks.clone(),
        };
        let mob_arc = Arc::new(warden);
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;

            goal_selector.add_goal(0, Box::new(EmergeGoal { emerge_ticks }));
            goal_selector.add_goal(0, Box::new(SwimGoal::default()));
            goal_selector.add_goal(4, Box::new(MeleeAttackGoal::new(1.0, true)));
            goal_selector.add_goal(5, Box::new(WanderAroundGoal::new(0.5)));
            goal_selector.add_goal(
                6,
                LookAtEntityGoal::with_default(mob_weak.clone(), &EntityType::PLAYER, 8.0),
            );
            goal_selector.add_goal(7, Box::new(RandomLookAroundGoal::default()));

            let target_selector = &mob_arc.mob_entity.target_selector;
            target_selector.add_goal(
                1,
                ActiveTargetGoal::with_default(&mob_arc.mob_entity, &EntityType::PLAYER, true),
            );
        };

        mob_arc
    }

    pub fn emerge(&self) {
        let entity = &self.mob_entity.living_entity.entity;
        entity.set_pose(EntityPose::Emerging);
        if entity.pose.load() != EntityPose::Emerging {
            return;
        }
        entity.data.store(1, Ordering::Relaxed);
        self.emerge_ticks.store(EMERGE_DURATION, Ordering::Relaxed);
        entity.world.load().play_sound_fine(
            Sound::EntityWardenAgitated,
            SoundCategory::Hostile,
            &entity.pos.load(),
            5.0,
            1.0,
        );
    }

    pub fn apply_darkness_around(
        world: &World,
        position: Vector3<f64>,
        source: Option<&dyn EntityBase>,
        radius: f64,
    ) {
        let darkness = Effect {
            effect_type: &StatusEffect::DARKNESS,
            duration: DARKNESS_DURATION,
            amplifier: 0,
            ambient: false,
            show_particles: false,
            show_icon: false,
            blend: false,
        };
        add_effect_to_players_around(
            world,
            source,
            position,
            radius,
            &darkness,
            DARKNESS_DISPLAY_LIMIT,
        );
    }
}

impl Mob for WardenEntity {
    fn get_walk_target_value_in(
        &self,
        _pos: &pumpkin_util::math::position::BlockPos,
        _level: &dyn SpawnRuleLevel,
    ) -> f32 {
        0.0
    }

    fn mob_is_pushable(&self) -> bool {
        let pose = self.mob_entity.living_entity.entity.pose.load();
        pose != EntityPose::Digging
            && pose != EntityPose::Emerging
            && self.mob_entity.living_entity.is_pushable()
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityWardenStep, 10.0, 1.0);
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        let entity = &self.mob_entity.living_entity.entity;
        if (entity.tick_count.load(Ordering::Relaxed) + entity.entity_id) % DARKNESS_INTERVAL == 0 {
            Self::apply_darkness_around(
                &entity.world.load(),
                entity.pos.load(),
                Some(self),
                DARKNESS_RADIUS,
            );
        }
    }

    fn check_spawn_obstruction(&self, level: &dyn SpawnRuleLevel) -> bool {
        let entity = &self.mob_entity.living_entity.entity;
        let bounding_box = entity.bounding_box.load();
        let position = entity.pos.load();
        let full_height_box = BoundingBox::new_from_pos(
            position.x,
            position.y,
            position.z,
            &Entity::type_dimensions(entity.entity_type),
        );
        !level.contains_any_liquid(bounding_box)
            && level.world().is_unobstructed(entity)
            && level.is_space_empty(full_height_box)
            && level
                .world()
                .no_entity_collision(Some(self), full_height_box)
            && level.world().no_border_collision(self, full_height_box)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entity::ai::{goal::goal_selector::GoalSelector, test_support},
        plugin::{
            BoxFuture, EventRwHandler,
            api::events::{EventPriority, entity::entity_pose_change::EntityPoseChangeEvent},
        },
        server::Server,
    };
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use std::sync::atomic::AtomicBool;

    struct PoseVeto {
        enabled: AtomicBool,
        attempts: AtomicI32,
    }
    impl EventRwHandler<EntityPoseChangeEvent> for PoseVeto {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntityPoseChangeEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.attempts.fetch_add(1, Ordering::Relaxed);
                if self.enabled.load(Ordering::Relaxed) {
                    event.cancelled = true;
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn warden_emergence_data_follows_committed_pose() -> Result<(), Box<dyn std::error::Error>>
    {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let warden = WardenEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::WARDEN,
        ));
        let veto = Arc::new(PoseVeto {
            enabled: AtomicBool::new(true),
            attempts: AtomicI32::new(0),
        });
        server
            .plugin_manager
            .register_blocking(veto.clone(), EventPriority::Normal, None);
        let entity = warden.get_entity();
        let data = || entity.create_spawn_packet().data.0;
        warden.emerge();
        assert_eq!(entity.pose.load(), EntityPose::Standing);
        assert_eq!(data(), 0);
        assert_eq!(warden.emerge_ticks.load(Ordering::Relaxed), 0);
        // Drive the real selector with the full and tick-only passes used by MobEntity.
        for vetoes in [0, 1, 5] {
            let selector = GoalSelector::default();
            selector.add_goal(
                0,
                Box::new(EmergeGoal {
                    emerge_ticks: warden.emerge_ticks.clone(),
                }),
            );
            veto.enabled.store(false, Ordering::Relaxed);
            warden.emerge();
            veto.attempts.store(0, Ordering::Relaxed);
            let exit = EMERGE_DURATION + 10 * vetoes;
            for tick in 0..=exit {
                veto.enabled.store(tick < exit, Ordering::Relaxed);
                if tick % 2 == 0 {
                    GoalSelector::tick(&selector, warden.as_ref());
                } else {
                    GoalSelector::tick_goals(&selector, warden.as_ref(), false);
                }
                let attempts = if tick < EMERGE_DURATION {
                    0
                } else {
                    1 + (tick - EMERGE_DURATION) / 10
                };
                assert_eq!(
                    veto.attempts.load(Ordering::Relaxed),
                    attempts,
                    "tick {tick}"
                );
                if tick < exit {
                    assert_eq!(entity.pose.load(), EntityPose::Emerging);
                    assert_eq!(data(), 1);
                }
            }
            assert_eq!(entity.pose.load(), EntityPose::Standing);
            assert_eq!(data(), 0);
        }
        world.level.shutdown().await;
        Ok(())
    }
}
