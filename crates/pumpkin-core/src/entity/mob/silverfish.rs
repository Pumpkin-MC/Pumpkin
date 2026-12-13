use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use std::sync::{Arc, Weak};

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
    fn set_body_yaw(&self, yaw: f32) {
        let entity = self.get_entity();
        entity.yaw.store(yaw);
        entity.body_yaw.store(yaw);
    }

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
                pending: None,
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
                pending: None,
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

    fn mob_read_nbt(&self, nbt: &pumpkin_nbt::compound::NbtCompound) {
        if nbt.get_list("Rotation").is_some() {
            self.set_body_yaw(self.get_entity().yaw.load());
        }
    }

    fn mob_ride_tick(&self) {
        let entity = self.get_entity();
        if let Some(vehicle) = entity.get_vehicle()
            && vehicle.get_entity().entity_type.boat.is_some()
        {
            // AbstractBoat.clampRotation sets both rotations before clamping the head.
            let yaw = vehicle.get_entity().yaw.load();
            self.set_body_yaw(yaw);
            let head = entity.head_yaw.load();
            let delta = pumpkin_util::math::wrap_degrees(yaw - head);
            let limit = self.get_max_head_rotation();
            entity
                .head_yaw
                .store(head + delta - delta.clamp(-limit, limit));
        }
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

// Only chunk I/O runs asynchronously. Goals re-read the live state on their next turn.
struct ChunkRequest {
    world: Weak<World>,
    task: tokio::task::JoinHandle<()>,
}

impl ChunkRequest {
    fn new(world: &Arc<World>, pos: BlockPos) -> Option<Self> {
        let level = world.level.clone();
        let task = world.level.spawn_task(async move {
            let load = level.get_or_fetch_chunk(pos.chunk_position(), |_| ());
            let _ = level.cancel_token.run_until_cancelled(load).await;
        })?;
        Some(Self {
            world: Arc::downgrade(world),
            task,
        })
    }

    fn same_world(&self, world: &Arc<World>) -> bool {
        self.world.as_ptr() == Arc::as_ptr(world)
    }
}

struct PendingScan {
    base: BlockPos,
    next: usize,
    request: ChunkRequest,
}

struct SilverfishWakeUpFriendsGoal {
    look_for_friends: Arc<AtomicI32>,
    pending: Option<PendingScan>,
}

impl Goal for SilverfishWakeUpFriendsGoal {
    fn can_start(&mut self, _mob: &dyn Mob) -> bool {
        self.look_for_friends.load(Relaxed) > 0
    }

    fn tick(&mut self, mob: &dyn Mob) {
        if self.look_for_friends.load(Relaxed) > 1 {
            if let Some(scan) = &self.pending
                && !scan.request.task.is_finished()
            {
                return;
            }
            self.look_for_friends.fetch_sub(1, Relaxed);
            return;
        }
        let world = mob.get_entity().world.load_full();
        let (base, next) = self
            .pending
            .take()
            .filter(|scan| scan.request.same_world(&world))
            .map_or_else(
                || (mob.get_entity().block_pos.load(), 0),
                |scan| (scan.base, scan.next),
            );
        self.pending = Self::scan(mob, &world, base, next);
        // Poll at 2 so only the following turn (1) needs global reach for block changes.
        self.look_for_friends
            .store(if self.pending.is_some() { 2 } else { 0 }, Relaxed);
    }
}

impl SilverfishWakeUpFriendsGoal {
    fn scan(mob: &dyn Mob, world: &Arc<World>, base: BlockPos, next: usize) -> Option<PendingScan> {
        let entity = mob.get_entity();
        let offsets = |limit| std::iter::once(0).chain((1..=limit).flat_map(|n: i32| [n, -n]));
        let positions = offsets(5).flat_map(|y| {
            offsets(10)
                .flat_map(move |x| offsets(10).map(move |z| base.offset(Vector3::new(x, y, z))))
        });
        for (index, pos) in positions.enumerate().skip(next) {
            let Some(state) = world.get_block_state_if_loaded(&pos) else {
                if !world.is_in_build_limit(pos) {
                    continue;
                }
                return Some(PendingScan {
                    base,
                    next: index,
                    request: ChunkRequest::new(world, pos)?,
                });
            };
            let Some(host) = InfestedBlock::host_state_by_infested(state) else {
                continue;
            };
            if world.level_info.load().game_rules.mob_griefing {
                let mut flags = BlockFlags::NOTIFY_ALL;
                if !world.level_info.load().game_rules.block_drops {
                    flags.insert(BlockFlags::SKIP_DROPS);
                }
                if !cancelled_block_change(entity, world, pos, BlockStateId::AIR)
                    && world
                        .break_block_if_state(&pos, state.id, flags, Some(mob))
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
            } else if !cancelled_block_change(entity, world, pos, host) {
                world.set_block_state_if(&pos, host, BlockFlags::NOTIFY_ALL, |id| id == state.id);
            }
            if mob.get_random().random::<bool>() {
                break;
            }
        }
        None
    }
}

struct SilverfishMergeWithStoneGoal {
    stroll: WanderAroundGoal,
    merge_direction: Option<BlockDirection>,
    pending: Option<(BlockPos, ChunkRequest)>,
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
            self.pending = None;
            return false;
        }
        let world = mob.get_entity().world.load_full();
        if world.level_info.load().game_rules.mob_griefing {
            let direction = if let Some((pos, request)) = self.pending.take()
                && let Some(direction) = self.merge_direction
                && request.same_world(&world)
                && Self::host_position(mob, direction) == pos
            {
                if !request.task.is_finished() {
                    self.pending = Some((pos, request));
                    return false;
                }
                Some(direction)
            } else if mob
                .get_random()
                .random_range(0..to_goal_ticks(Self::INTERVAL))
                == 0
            {
                let directions = BlockDirection::all();
                Some(directions[mob.get_random().random_range(0..directions.len())])
            } else {
                None
            };
            if let Some(direction) = direction {
                let pos = Self::host_position(mob, direction);
                if let Some(state) = world.get_block_state_if_loaded(&pos) {
                    if state.id.to_block().id.infested_by_host().is_some() {
                        self.merge_direction = Some(direction);
                        return true;
                    }
                } else if world.is_in_build_limit(pos) {
                    self.merge_direction = Some(direction);
                    self.pending = ChunkRequest::new(&world, pos).map(|request| (pos, request));
                    return false;
                }
            }
        }
        self.pending = None;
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

    #[tokio::test]
    async fn riding_a_boat_turns_the_body_and_limits_the_head()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::vehicle::boat::BoatEntity;
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = Vector3::new(0.5, 64.0, 0.5);
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            pos,
            &EntityType::OAK_BOAT,
        )));
        let silverfish =
            SilverfishEntity::new(Entity::new(world.clone(), pos, &EntityType::SILVERFISH));
        assert!(
            boat.get_entity()
                .add_passenger(boat.clone(), silverfish.clone())
        );
        boat.get_entity().yaw.store(120.0);
        crate::entity::ride_tick_riders(boat.as_ref());
        let entity = silverfish.get_entity();
        assert_eq!(entity.yaw.load(), 120.0);
        assert_eq!(entity.body_yaw.load(), 120.0);
        assert_eq!(entity.head_yaw.load(), 45.0);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wake_up_resumes_at_an_unloaded_nest() -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_world::chunk::ChunkData;
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        world.level.set_world_gen(
            pumpkin_world::generation::get_world_gen(
                pumpkin_util::world_seed::Seed(0),
                pumpkin_data::dimension::Dimension::OVERWORLD,
                true,
                Vec::new(),
                "minecraft:plains".to_owned(),
            )
            .into(),
        );
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.game_rules.mob_griefing = false;
            info
        });
        let base = BlockPos::new(8, 80, 15);
        let nest = BlockPos::new(8, 80, 16);
        let chunk = nest.chunk_position();
        world
            .level
            .loaded_chunks
            .insert(base.chunk_position(), ChunkData::empty_sync(0, 0));
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(0, 1));
        world.set_block_state(
            &nest,
            Block::INFESTED_STONE.default_state.id,
            BlockFlags::FORCE_STATE,
        );
        let (_, saved) = world
            .level
            .loaded_chunks
            .remove(&chunk)
            .ok_or("missing nest chunk")?;
        world.level.write_chunks(vec![(chunk, saved)]).await;
        assert!(world.level.is_chunk_generated(chunk).await);
        assert!(!world.level.is_chunk_loaded(&chunk));
        let silverfish = SilverfishEntity::new(Entity::new(
            world.clone(),
            base.to_f64(),
            &EntityType::SILVERFISH,
        ));
        silverfish.wake_up_friends_ticks.store(1, Relaxed);
        let mut goal = SilverfishWakeUpFriendsGoal {
            look_for_friends: silverfish.wake_up_friends_ticks.clone(),
            pending: None,
        };
        goal.tick(silverfish.as_ref());
        assert!(goal.can_start(silverfish.as_ref()));
        assert!(!silverfish.has_global_tick_reach());
        silverfish
            .get_entity()
            .set_pos(Vector3::new(8.5, 80.0, 1.5));
        let scan = goal.pending.as_mut().ok_or("missing chunk request")?;
        tokio::time::timeout(std::time::Duration::from_secs(20), &mut scan.request.task).await??;
        goal.tick(silverfish.as_ref());
        assert!(silverfish.has_global_tick_reach());
        assert_eq!(world.get_block(&nest), &Block::INFESTED_STONE);
        goal.tick(silverfish.as_ref());
        assert_eq!(world.get_block(&nest), &Block::STONE);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn spawn_excludes_survival_players_strictly_inside_five_blocks()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{
            ai::test_support, mob::spawn::EntitySpawnReason, r#type::check_spawn_rules,
        };
        use pumpkin_util::GameMode;
        use pumpkin_world::chunk::ChunkData;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos.down(),
            Block::STONE.default_state.id,
            BlockFlags::FORCE_STATE,
        );
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "SpawnCheck")?;
        let can_spawn = |reason| {
            check_spawn_rules(&EntityType::SILVERFISH, world.as_ref(), &pos, false, reason)
        };
        player.gamemode.store(GameMode::Survival);
        player
            .get_entity()
            .set_pos(pos.to_centered_f64().add_raw(5.0, 0.0, 0.0));
        assert!(can_spawn(EntitySpawnReason::Natural));
        player
            .get_entity()
            .set_pos(pos.to_centered_f64().add_raw(4.99, 0.0, 0.0));
        assert!(!can_spawn(EntitySpawnReason::Natural));
        assert!(can_spawn(EntitySpawnReason::Spawner));
        player.gamemode.store(GameMode::Creative);
        assert!(can_spawn(EntitySpawnReason::Natural));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn waking_friends_rolls_loot_with_the_live_block_and_breaker()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::data::datapack::loot_table_loader::parse_loot_table;
        use crate::entity::ai::goal::goal_selector::GoalSelector;
        use pumpkin_world::chunk::ChunkData;

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let nest = BlockPos::new(8, 64, 9);
        world
            .level
            .loaded_chunks
            .insert(nest.chunk_position(), ChunkData::empty_sync(0, 0));
        let table = parse_loot_table(r#"{"pools":[{
            "rolls":1,
            "condition":{"type":"minecraft:all_of","terms":[
                {"type":"minecraft:location_check","predicate":{"block":{"blocks":"minecraft:infested_stone"}}},
                {"type":"minecraft:entity_properties","entity":"this","predicate":{"type":"minecraft:silverfish"}}
            ]},
            "entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]
        }]}"#).ok_or("invalid loot table")?;
        server
            .datapack_manager
            .insert_loot_table("minecraft:blocks/infested_stone".into(), Arc::new(table));
        for block_drops in [false, true] {
            world.level_info.rcu(|current| {
                let mut info = (**current).clone();
                info.game_rules.block_drops = block_drops;
                info
            });
            world.set_block_state(
                &nest,
                Block::INFESTED_STONE.default_state.id,
                BlockFlags::FORCE_STATE,
            );
            let silverfish = SilverfishEntity::new(Entity::new(
                world.clone(),
                Vector3::new(8.5, 64.0, 8.5),
                &EntityType::SILVERFISH,
            ));
            silverfish.on_damage_attempt(DamageType::MAGIC, None);
            for _ in 0..10 {
                GoalSelector::tick(&silverfish.entity.goals_selector, silverfish.as_ref());
            }
            assert_eq!(world.get_block(&nest), &Block::AIR);
            assert_eq!(
                block_drops,
                world
                    .entities
                    .load()
                    .iter()
                    .any(|e| e.get_entity().entity_type == &EntityType::ITEM)
            );
        }
        world.level.shutdown().await;
        Ok(())
    }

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
