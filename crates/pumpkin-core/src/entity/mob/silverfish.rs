use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::{EntityStatus, EntityType};
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockDirection, BlockState, BlockStateId};
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_util::resource_location::ToResourceLocation;
use pumpkin_world::world::BlockFlags;
use rand::RngExt;

use crate::block::blocks::infested::InfestedBlock;
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::goal::{
    Controls, Goal, climb_on_top_of_powder_snow::ClimbOnTopOfPowderSnowGoal,
    melee_attack::MeleeAttackGoal, revenge::RevengeGoal, swim::SwimGoal, to_goal_ticks,
    wander_around::WanderAroundGoal,
};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::mob::{Mob, MobEntity, spawn::SpawnRuleLevel};
use crate::entity::{Entity, EntityBase};
use crate::plugin::api::events::entity::entity_change_block::EntityChangeBlockEvent;
use crate::world::{World, game_event::GameEventContext};

const SILVERFISH_HUNTS: &[Hunt] = &[Hunt::new(2, TargetMatch::Type(&EntityType::PLAYER), true)];

pub struct SilverfishEntity {
    pub entity: Arc<MobEntity>,
    wake_up_friends_ticks: Arc<AtomicI32>,
}

impl SilverfishEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let entity = Arc::new(MobEntity::new(entity));
        let wake_up_friends_ticks = Arc::new(AtomicI32::new(0));
        let goals = &entity.goals_selector;
        goals.add_goal(1, Box::new(SwimGoal::default()));
        goals.add_goal(1, Box::new(ClimbOnTopOfPowderSnowGoal));
        goals.add_goal(
            3,
            Box::new(SilverfishWakeUpFriendsGoal {
                look_for_friends: wake_up_friends_ticks.clone(),
            }),
        );
        goals.add_goal(4, Box::new(MeleeAttackGoal::new(1.0, false)));
        goals.add_goal(
            5,
            Box::new(SilverfishMergeWithStoneGoal {
                stroll: WanderAroundGoal::with_interval(
                    1.0,
                    SilverfishMergeWithStoneGoal::INTERVAL,
                ),
                merge_direction: None,
            }),
        );

        let targets = &entity.target_selector;
        targets.add_goal(1, Box::new(RevengeGoal::new(true).alerting_others()));
        hunting::apply(targets, &entity, SILVERFISH_HUNTS);

        Arc::new(Self {
            entity,
            wake_up_friends_ticks,
        })
    }
}

impl Mob for SilverfishEntity {
    fn get_walk_target_value_in(&self, pos: &BlockPos, level: &dyn SpawnRuleLevel) -> f32 {
        if level.get_block(&pos.down()).id.infested_by_host().is_some() {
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

    fn on_damage_attempt(&self, damage_type: DamageType, cause: Option<&dyn EntityBase>) {
        if cause.is_some()
            || damage_type.has_tag(&tag::DamageType::MINECRAFT_ALWAYS_TRIGGERS_SILVERFISH)
        {
            let _ =
                self.wake_up_friends_ticks
                    .compare_exchange(0, to_goal_ticks(20), Relaxed, Relaxed);
        }
    }

    fn has_global_tick_reach(&self) -> bool {
        // A wake-up can break distant blocks, spawn mobs and notify their neighbours.
        self.wake_up_friends_ticks.load(Relaxed) == 1
    }
}

struct SilverfishWakeUpFriendsGoal {
    look_for_friends: Arc<AtomicI32>,
}

impl Goal for SilverfishWakeUpFriendsGoal {
    fn can_start(&mut self, _mob: &dyn Mob) -> bool {
        self.look_for_friends.load(Relaxed) > 0
    }

    fn tick(&mut self, mob: &dyn Mob) {
        if self.look_for_friends.fetch_sub(1, Relaxed) != 1 {
            return;
        }
        let entity = mob.get_entity();
        let world = entity.world.load_full();
        let base = entity.block_pos.load();

        let offsets = |limit| std::iter::once(0).chain((1..=limit).flat_map(|n: i32| [n, -n]));
        for y in offsets(5) {
            for x in offsets(10) {
                for z in offsets(10) {
                    let pos = base.offset(Vector3::new(x, y, z));
                    let state = world.get_block_state(&pos);
                    let Some(host) = InfestedBlock::host_state_by_infested(state) else {
                        continue;
                    };
                    if world.level_info.load().game_rules.mob_griefing {
                        if !cancelled_block_change(entity, &world, pos, BlockStateId::AIR)
                            && world
                                .break_block_if_state(&pos, state.id, BlockFlags::NOTIFY_ALL)
                                .is_some()
                        {
                            world.emit_game_event_with_context(
                                GameEvent::BlockDestroy.name(),
                                pos.to_centered_f64(),
                                &GameEventContext {
                                    source_entity: Some(mob),
                                },
                            );
                        }
                    } else if !cancelled_block_change(entity, &world, pos, host) {
                        world.set_block_state_if(&pos, host, BlockFlags::NOTIFY_ALL, |id| {
                            id == state.id
                        });
                    }
                    if mob.get_random().random::<bool>() {
                        return;
                    }
                }
            }
        }
    }
}

struct SilverfishMergeWithStoneGoal {
    stroll: WanderAroundGoal,
    merge_direction: Option<BlockDirection>,
}

impl SilverfishMergeWithStoneGoal {
    const INTERVAL: i32 = 10;

    fn host_position(mob: &dyn Mob, direction: BlockDirection) -> BlockPos {
        let pos = mob.get_entity().pos.load();
        BlockPos::containing(pos.x, pos.y + 0.5, pos.z).offset(direction.to_offset())
    }
}

impl Goal for SilverfishMergeWithStoneGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        if mob.get_mob_entity().get_target().is_some() || !mob.is_navigator_idle() {
            return false;
        }
        let world = mob.get_entity().world.load();
        if world.level_info.load().game_rules.mob_griefing
            && mob
                .get_random()
                .random_range(0..to_goal_ticks(Self::INTERVAL))
                == 0
        {
            let directions = BlockDirection::all();
            let direction = directions[mob.get_random().random_range(0..directions.len())];
            let pos = Self::host_position(mob, direction);
            if world.get_block(&pos).id.infested_by_host().is_some() {
                self.merge_direction = Some(direction);
                return true;
            }
        }
        self.merge_direction = None;
        self.stroll.can_start(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.merge_direction.is_none() && self.stroll.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        let Some(direction) = self.merge_direction else {
            self.stroll.start(mob);
            return;
        };
        let pos = Self::host_position(mob, direction);
        let entity = mob.get_entity();
        let world = entity.world.load_full();
        let state = world.get_block_state(&pos);
        if let Some(infested) = InfestedBlock::infested_state_by_host(state)
            && !cancelled_block_change(entity, &world, pos, infested)
            && world
                .set_block_state_if(&pos, infested, BlockFlags::NOTIFY_ALL, |id| id == state.id)
                .is_some()
        {
            world.broadcast_entity_event(
                entity,
                EntityStatus::SilverfishMergeAnim,
                ActorEventID::SilverfishMergeAnimation,
            );
            entity.remove();
        }
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.stroll.stop(mob);
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }
}

fn cancelled_block_change(
    entity: &Entity,
    world: &World,
    pos: BlockPos,
    new: BlockStateId,
) -> bool {
    world.cancelled_by_plugin(|| {
        EntityChangeBlockEvent::new(
            entity.entity_id,
            pos,
            Block::from_state_id(new).to_resource_location(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_attacker_alerts_friends_during_the_hurt_cooldown()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::goal::goal_selector::GoalSelector;

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = Vector3::new(0.0, 64.0, 0.0);
        let silverfish =
            SilverfishEntity::new(Entity::new(world.clone(), pos, &EntityType::SILVERFISH));
        let attacker = Entity::new(world.clone(), pos, &EntityType::COW);
        let goals = &silverfish.entity.goals_selector;

        assert!(silverfish.damage(silverfish.as_ref(), 2.0, DamageType::GENERIC));
        GoalSelector::tick(goals, silverfish.as_ref());
        assert!(!goals.is_running::<SilverfishWakeUpFriendsGoal>());

        assert!(!silverfish.damage_with_context(
            silverfish.as_ref(),
            1.0,
            DamageType::MOB_ATTACK,
            None,
            Some(&attacker),
            Some(&attacker),
        ));
        GoalSelector::tick(goals, silverfish.as_ref());
        assert!(goals.is_running::<SilverfishWakeUpFriendsGoal>());

        world.level.shutdown().await;
        Ok(())
    }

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
