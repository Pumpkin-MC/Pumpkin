use super::{Controls, Goal, GoalReach};

use crate::entity::EntityBase;
use crate::entity::ai::goal::revenge::MobFilter;
use crate::entity::ai::pathfinder::path::Path;
use crate::entity::mob::Mob;
use crate::entity::predicate::EntityPredicate;
use crate::plugin::api::events::entity::entity_target::TargetReason;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;
use std::sync::atomic::Ordering;

const COOLDOWN_BETWEEN_CAN_USE_CHECKS: i64 = 20;
const FAILED_PATH_RECALC_PENALTY: i32 = 15;

type AttackCheck = fn(&mut MeleeAttackGoal, &dyn Mob, &dyn EntityBase);

pub struct MeleeAttackGoal {
    goal_control: Controls,
    speed: f64,
    pause_when_mob_idle: bool,
    path: Option<Path>,
    update_countdown_ticks: i32,
    cooldown: i32,
    attack_interval_ticks: i32,
    last_update_time: i64,
    last_target_position: Option<Vector3<f64>>,
    gate: Option<MobFilter>,
    attack: Option<fn(&dyn Mob, &dyn EntityBase)>,
    check: Option<AttackCheck>,
    on_stop: Option<fn(&dyn Mob)>,
}

impl MeleeAttackGoal {
    #[must_use]
    pub fn new(speed: f64, pause_when_mob_idle: bool) -> Self {
        Self {
            goal_control: Controls::MOVE | Controls::LOOK,
            speed,
            pause_when_mob_idle,
            path: None,
            update_countdown_ticks: 0,
            cooldown: 0,
            attack_interval_ticks: 20,
            last_update_time: 0,
            last_target_position: None,
            gate: None,
            attack: None,
            check: None,
            on_stop: None,
        }
    }

    /// Sets the ticks between attacks.
    #[must_use]
    pub const fn with_attack_interval(mut self, attack_interval: i32) -> Self {
        self.attack_interval_ticks = attack_interval;
        self
    }

    /// Extra condition for starting and for continuing
    #[must_use]
    pub const fn gated_by(mut self, gate: MobFilter) -> Self {
        self.gate = Some(gate);
        self
    }

    /// Replaces the swing and hit, vanilla `checkAndPerformAttack` overrides.
    #[must_use]
    pub const fn performing(mut self, attack: fn(&dyn Mob, &dyn EntityBase)) -> Self {
        self.attack = Some(attack);
        self
    }

    /// Replaces the whole `checkAndPerformAttack`, which runs every tick once the target is set.
    /// When set, `performing` is ignored.
    #[must_use]
    pub const fn checking(mut self, check: AttackCheck) -> Self {
        self.check = Some(check);
        self
    }

    /// Runs at the start of `stop`, for subclasses that override it.
    #[must_use]
    pub const fn on_stop(mut self, step: fn(&dyn Mob)) -> Self {
        self.on_stop = Some(step);
        self
    }

    #[must_use]
    pub fn get_max_cooldown(&self) -> i32 {
        self.get_tick_count(self.attack_interval_ticks)
    }

    pub fn reset_attack_cooldown(&mut self) {
        self.cooldown = self.get_max_cooldown();
    }

    #[must_use]
    pub const fn get_ticks_until_next_attack(&self) -> i32 {
        self.cooldown
    }

    #[cfg(test)]
    pub(crate) const fn set_ticks_until_next_attack(&mut self, ticks: i32) {
        self.cooldown = ticks;
    }

    #[must_use]
    pub const fn is_time_to_attack(&self) -> bool {
        self.get_ticks_until_next_attack() <= 0
    }

    #[must_use]
    pub fn can_perform_attack(&self, mob: &dyn Mob, target: &dyn EntityBase) -> bool {
        self.is_time_to_attack()
            && mob.is_in_attack_range(target)
            && mob.has_line_of_sight(target.get_entity())
    }

    fn check_and_perform_attack(&mut self, mob: &dyn Mob, target: &dyn EntityBase) {
        if let Some(check) = self.check {
            check(self, mob, target);
            return;
        }
        if !self.can_perform_attack(mob, target) {
            return;
        }
        self.reset_attack_cooldown();
        if let Some(attack) = self.attack {
            attack(mob, target);
            return;
        }

        mob.get_mob_entity().living_entity.swing_hand();
        let damaged = mob.do_hurt_target(target);
        if damaged {
            mob.on_attack(target);
        }
    }
}

impl Goal for MeleeAttackGoal {
    fn tick_reach(&self, mob: &dyn Mob, _running: bool) -> Option<GoalReach> {
        let mob_entity = mob.get_mob_entity();
        let mut links = Vec::new();
        let block_reads = if let Some(target) = mob_entity.get_target() {
            let target_entity = target.get_entity();
            links.push(target_entity.entity_id);
            let dist = mob_entity
                .living_entity
                .entity
                .pos
                .load()
                .squared_distance_to_vec(&target_entity.pos.load())
                .sqrt();
            if !dist.is_finite() {
                return None;
            }
            // `MeleeAttackGoal::tick` calls `has_line_of_sight` (capped at 128 blocks).
            dist.min(128.0)
        } else {
            0.0
        };
        Some(GoalReach {
            speed: self.speed,
            block_reads,
            can_knock_back: true,
            links,
            ..GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        if self.gate.is_some_and(|gate| !gate(mob)) {
            return false;
        }
        let time = mob.get_entity().world.load().get_world_age();

        if time - self.last_update_time < COOLDOWN_BETWEEN_CAN_USE_CHECKS {
            return false;
        }
        self.last_update_time = time;

        let mob_entity = mob.get_mob_entity();
        let Some(target) = mob_entity.get_target() else {
            return false;
        };
        if !target.get_entity().is_alive() {
            return false;
        }
        let target_pos = target.get_entity().pos.load();
        let steered = mob_entity.steered();
        let owner = &steered.mob_entity().living_entity;
        self.path = steered.navigator().create_path(owner, target_pos, 0);
        self.path.is_some() || mob.is_in_attack_range(target.as_ref())
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        if self.gate.is_some_and(|gate| !gate(mob)) {
            return false;
        }
        let mob_entity = mob.get_mob_entity();
        let Some(target) = mob_entity.get_target() else {
            return false;
        };
        if !target.get_entity().is_alive() {
            return false;
        }

        if !self.pause_when_mob_idle {
            return !mob_entity.steered().navigator().is_done();
        }

        let is_valid_target = !target
            .get_player()
            .is_some_and(|p| p.is_spectator() || p.is_creative());

        let in_range =
            mob_entity.is_in_position_target_range_pos(&target.get_entity().block_pos.load());

        in_range && is_valid_target
    }

    fn start(&mut self, mob: &dyn Mob) {
        let mob_entity = mob.get_mob_entity();
        let mut path = self.path.take();
        let steered = mob_entity.steered();
        let owner = &steered.mob_entity().living_entity;
        let mut navigator = steered.navigator();
        let world = owner.entity.world.load();
        let current_world_change = (
            world.uuid,
            world.navigation_change_sequence.load(Ordering::Acquire),
        );
        // GoalSelector drains navigation notifications after `can_start`, before `self.path` is
        // installed, so recompute if a block changed between `can_start` and `start`.
        if path
            .as_ref()
            .and_then(|cached| cached.world_change)
            .is_some_and(|seen| seen != current_world_change)
            && let Some(target) = mob_entity.get_target()
        {
            path = navigator.create_path(owner, target.get_entity().pos.load(), 0);
        }
        navigator.move_to_path(path, self.speed, owner);
        mob_entity.set_attacking(true);
        self.update_countdown_ticks = 0;
        self.cooldown = 0;
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if let Some(on_stop) = self.on_stop {
            on_stop(mob);
        }
        let mob_entity = mob.get_mob_entity();
        // Only clear target if they switched to creative/spectator
        let should_clear = mob_entity.get_target().as_deref().is_some_and(|entity| {
            !EntityPredicate::ExceptCreativeOrSpectator.test(entity.get_entity())
        });
        if should_clear {
            mob.set_mob_target(None, TargetReason::ForgotTarget);
        }

        mob_entity.set_attacking(false);

        // Vanilla: this.mob.getNavigation().stop()
        mob_entity.steered().navigator().stop();
        self.path = None;
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let mob_entity = mob.get_mob_entity();
        let Some(target) = mob_entity.get_target() else {
            return;
        };

        mob_entity
            .look_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .look_at_entity_with_range(&target, 30.0, 30.0);

        self.update_countdown_ticks = (self.update_countdown_ticks - 1).max(0);

        let current_target_pos = target.get_entity().pos.load();
        let has_line_of_sight =
            self.pause_when_mob_idle || mob.has_line_of_sight(target.get_entity());
        let should_update_nav = has_line_of_sight
            && self.update_countdown_ticks <= 0
            && (self.last_target_position.is_none_or(|last_pos| {
                current_target_pos.squared_distance_to_vec(&last_pos) >= 1.0
            }) || mob.get_random().random::<f32>() < 0.05);

        if should_update_nav {
            let mob_pos = mob.get_entity().pos.load();
            let dist_sq = mob_pos.squared_distance_to_vec(&current_target_pos);
            self.last_target_position = Some(current_target_pos);
            self.update_countdown_ticks = 4 + mob.get_random().random_range(0..7);
            if dist_sq > 1024.0 {
                self.update_countdown_ticks += 10;
            } else if dist_sq > 256.0 {
                self.update_countdown_ticks += 5;
            }
            let moved = {
                let steered = mob_entity.steered();
                let owner = &steered.mob_entity().living_entity;
                steered
                    .navigator()
                    .move_to_target(current_target_pos, self.speed, owner)
            };
            if !moved {
                self.update_countdown_ticks += FAILED_PATH_RECALC_PENALTY;
            }
            self.update_countdown_ticks = self.get_tick_count(self.update_countdown_ticks);
        }

        self.cooldown = (self.cooldown - 1).max(0);
        self.check_and_perform_attack(mob, target.as_ref());
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn controls(&self) -> Controls {
        self.goal_control
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pumpkin_data::{Block, entity::EntityType};
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    use super::*;
    use crate::entity::{
        Entity, ai::test_support::world, mob::zombie::ZombieEntityBase,
        passive::villager::VillagerEntity,
    };
    use crate::world::World;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn set_block(world: &Arc<World>, pos: BlockPos, block: &Block) {
        world.set_block_state(
            &pos,
            block.default_state.id,
            BlockFlags::SKIP_BLOCK_ADDED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE,
        );
    }

    fn build_fence_deck(world: &Arc<World>) {
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        for x in 0..=8 {
            for z in 0..=8 {
                set_block(world, BlockPos::new(x, 63, z), &Block::SPRUCE_PLANKS);
            }
        }
        set_block(world, BlockPos::new(6, 64, 5), &Block::COBBLESTONE_WALL);
        set_block(world, BlockPos::new(5, 64, 6), &Block::OAK_FENCE);
    }

    fn spawn_zombie(world: &Arc<World>, pos: Vector3<f64>) -> Arc<ZombieEntityBase> {
        let zombie = ZombieEntityBase::new(Entity::new(world.clone(), pos, &EntityType::ZOMBIE));
        zombie
            .mob_entity
            .living_entity
            .entity
            .on_ground
            .store(true, Ordering::Relaxed);
        zombie
    }

    fn spawn_target(world: &Arc<World>, pos: Vector3<f64>) -> Arc<VillagerEntity> {
        let target = VillagerEntity::new(Entity::new(world.clone(), pos, &EntityType::VILLAGER));
        target
            .mob_entity
            .living_entity
            .entity
            .on_ground
            .store(true, Ordering::Relaxed);
        target
    }

    #[tokio::test]
    async fn melee_attack_paths_into_target_block_against_fence_corner() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        build_fence_deck(&world);
        world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age = 40;

        // Zombie stands at the near edge of (4, 64, 5), out of melee reach of a target
        // pressed against the wall/fence corner at the far edge of (5, 64, 5).
        let zombie = spawn_zombie(&world, Vector3::new(4.06, 64.0, 5.5));
        let target = spawn_target(&world, Vector3::new(5.8, 64.0, 5.5));
        zombie.set_mob_target(Some(target.clone()), TargetReason::ClosestEntity);

        let mut goal = MeleeAttackGoal::new(1.0, false);
        assert!(goal.can_start(zombie.as_ref()));
        goal.start(zombie.as_ref());
        goal.tick(zombie.as_ref());

        let path_end = zombie
            .mob_entity
            .steered()
            .navigator()
            .get_path()
            .and_then(|path| path.get_end_node().map(|node| node.pos));
        assert_eq!(
            path_end,
            Some(BlockPos::new(5, 64, 5)),
            "melee path must reach the target block (reach_range = 0), not stop one block short"
        );

        let living = &zombie.mob_entity.living_entity;
        let next = zombie.mob_entity.steered().navigator().tick(living);
        assert!(
            next.is_some(),
            "zombie should keep walking into the target block instead of finishing at (4.06, 64, 5.5)"
        );
        assert!(goal.should_continue(zombie.as_ref()));
        drop(target);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn melee_attack_can_start_requires_path_or_attack_range() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        build_fence_deck(&world);
        world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age = 40;

        let zombie = spawn_zombie(&world, Vector3::new(2.5, 64.0, 5.5));
        // Mid-air ground mob cannot compute a path.
        zombie
            .mob_entity
            .living_entity
            .entity
            .on_ground
            .store(false, Ordering::Relaxed);
        let far_target = spawn_target(&world, Vector3::new(6.5, 64.0, 5.5));
        zombie.set_mob_target(Some(far_target.clone()), TargetReason::ClosestEntity);

        let mut goal = MeleeAttackGoal::new(1.0, false);
        assert!(
            !goal.can_start(zombie.as_ref()),
            "must not start when no path can be created and target is out of melee range"
        );

        world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age = 60;
        let close_target = spawn_target(&world, Vector3::new(3.2, 64.0, 5.5));
        zombie.set_mob_target(Some(close_target.clone()), TargetReason::ClosestEntity);
        assert!(
            goal.can_start(zombie.as_ref()),
            "must still start without a path when target is already in melee attack range"
        );
        drop((far_target, close_target));

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn melee_attack_backs_off_fifteen_ticks_when_repath_fails() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        build_fence_deck(&world);
        world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age = 40;

        let zombie = spawn_zombie(&world, Vector3::new(2.5, 64.0, 5.5));
        let target = spawn_target(&world, Vector3::new(5.5, 64.0, 5.5));
        zombie.set_mob_target(Some(target.clone()), TargetReason::ClosestEntity);

        let mut goal = MeleeAttackGoal::new(1.0, true);
        assert!(goal.can_start(zombie.as_ref()));
        goal.start(zombie.as_ref());

        // Force create_path to return None during tick repathing.
        zombie
            .mob_entity
            .living_entity
            .entity
            .on_ground
            .store(false, Ordering::Relaxed);
        goal.tick(zombie.as_ref());

        // Base delay is 4..=10, plus 15 on failure => 19..=25.
        // MeleeAttackGoal runs every tick, so get_tick_count returns the value unchanged.
        assert!(
            (19..=25).contains(&goal.update_countdown_ticks),
            "expected +15 tick failure backoff (19..=25), got {}",
            goal.update_countdown_ticks
        );
        drop(target);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn first_route_rechecks_a_wall_placed_before_publication() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        build_fence_deck(&world);
        world.level_time.lock().map_err(|_| "time")?.world_age = 40;
        let wall = BlockPos::new(4, 64, 5);
        *world.active_chunks.write().map_err(|_| "active chunks")? =
            Arc::new(std::iter::once(wall.chunk_position()).collect());
        let zombie = spawn_zombie(&world, Vector3::new(2.5, 64.0, 5.5));
        assert!(world.add_entity_silent(zombie.clone()));
        let crosses_wall = {
            let living = &zombie.mob_entity.living_entity;
            let mut nav = zombie
                .mob_entity
                .navigator
                .lock()
                .map_err(|_| "navigator")?;
            let path = nav
                .create_path(living, Vector3::new(5.5, 64.0, 5.5), 0)
                .ok_or("route")?;
            assert!(path.get_nodes().iter().any(|node| node.pos == wall));
            for pos in [wall, wall.up()] {
                world.set_block_state(
                    &pos,
                    Block::STONE.default_state.id,
                    BlockFlags::NOTIFY_LISTENERS | BlockFlags::UPDATE_KNOWN_SHAPE,
                );
            }
            nav.move_to_path(Some(path), 1.0, living);
            nav.get_path()
                .is_some_and(|p| p.get_nodes().iter().any(|node| node.pos == wall))
        };
        assert!(!crosses_wall);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn melee_attack_recomputes_stale_cached_path_on_start() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        build_fence_deck(&world);
        world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age = 40;

        let zombie = spawn_zombie(&world, Vector3::new(2.5, 64.0, 5.5));
        let target = spawn_target(&world, Vector3::new(5.5, 64.0, 5.5));
        zombie.set_mob_target(Some(target.clone()), TargetReason::ClosestEntity);

        let mut goal = MeleeAttackGoal::new(1.0, false);
        assert!(goal.can_start(zombie.as_ref()));

        // Block the direct corridor after `can_start` and bump navigation_change_sequence as
        // a world block change does before `start` installs the cached path.
        set_block(&world, BlockPos::new(4, 64, 5), &Block::STONE);
        set_block(&world, BlockPos::new(4, 65, 5), &Block::STONE);
        world
            .navigation_change_sequence
            .fetch_add(1, Ordering::AcqRel);

        goal.start(zombie.as_ref());
        let crosses_wall = zombie
            .mob_entity
            .steered()
            .navigator()
            .get_path()
            .is_some_and(|path| {
                path.get_nodes()
                    .iter()
                    .any(|node| node.pos == BlockPos::new(4, 64, 5))
            });
        assert!(
            !crosses_wall,
            "start() must recompute cached path when blocks changed after can_start()"
        );
        drop(target);

        world.level.shutdown().await;
        Ok(())
    }
}
