//! Vanilla `Fox` inner goals.

use std::f64::consts::TAU;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Weak};

use pumpkin_data::block_properties::NetherWartLikeProperties;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::entity::{EntityPose, EntityType};
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::{Block, BlockStateId};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::math::{rot_lerp, signum};
use pumpkin_world::world::BlockFlags;
use rand::RngExt;

use super::{FoxEntity, as_fox, is_thundering};
use crate::block::blocks::plant::cave_vines::CaveVinesBlock;
use crate::entity::EntityBase;
use crate::entity::ai::goal::breed::BreedGoal;
use crate::entity::ai::goal::melee_attack::MeleeAttackGoal;
use crate::entity::ai::goal::move_to_target_pos::{MoveToTargetPos, MoveToTargetPosGoal};
use crate::entity::ai::goal::stroll_through_village::StrollThroughVillageGoal;
use crate::entity::ai::goal::track_target::TrackTargetGoal;
use crate::entity::ai::goal::{Controls, Goal, GoalReach, ParentHandle, to_goal_ticks};
use crate::entity::ai::pathfinder::NavigatorGoal;
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::ai::target_predicate::TargetPredicate;
use crate::entity::mob::Mob;
use crate::entity::mob::neutral::find_by_uuid;
use crate::entity::player::Player;
use crate::plugin::api::events::entity::entity_target::TargetReason;
use crate::world::World;
use crate::world::game_event::GameEventContext;

type FoxCheck = fn(&FoxEntity) -> bool;

/// A shared goal with the checks and start step of vanilla's fox subclass.
pub struct FoxGoal<G> {
    inner: G,
    start_if: Option<FoxCheck>,
    continue_if: Option<FoxCheck>,
    on_start: Option<fn(&FoxEntity)>,
}

impl<G: Goal> FoxGoal<G> {
    pub const fn new(inner: G) -> Self {
        Self {
            inner,
            start_if: None,
            continue_if: None,
            on_start: None,
        }
    }

    /// Extra `canUse` check.
    pub const fn start_if(mut self, check: FoxCheck) -> Self {
        self.start_if = Some(check);
        self
    }

    /// Extra `canUse` and `canContinueToUse` check.
    pub const fn gated(mut self, check: FoxCheck) -> Self {
        self.start_if = Some(check);
        self.continue_if = Some(check);
        self
    }

    pub const fn on_start(mut self, step: fn(&FoxEntity)) -> Self {
        self.on_start = Some(step);
        self
    }

    fn passes(mob: &dyn Mob, check: Option<FoxCheck>) -> bool {
        check.is_none_or(|check| as_fox(mob).is_some_and(check))
    }
}

impl<G: Goal> Goal for FoxGoal<G> {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        Self::passes(mob, self.start_if) && self.inner.can_start(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        Self::passes(mob, self.continue_if) && self.inner.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        if let Some(step) = self.on_start
            && let Some(fox) = as_fox(mob)
        {
            step(fox);
        }
        self.inner.start(mob);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.inner.stop(mob);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.inner.tick(mob);
    }

    fn should_run_every_tick(&self) -> bool {
        self.inner.should_run_every_tick()
    }

    fn can_stop(&self) -> bool {
        self.inner.can_stop()
    }

    fn controls(&self) -> Controls {
        self.inner.controls()
    }

    /// The fox checks only read the fox itself.
    fn tick_reach(&self, mob: &dyn Mob, running: bool) -> Option<GoalReach> {
        self.inner.tick_reach(mob, running)
    }
}

/// Vanilla `FoxFloatGoal`: keeps the fox floating above 0.25 blocks of water or in lava.
#[derive(Default)]
pub struct FoxFloatGoal;

impl FoxFloatGoal {
    fn is_in_floatable_fluid(mob: &dyn Mob) -> bool {
        let entity = mob.get_entity();
        let in_water = entity.touching_water.load(Relaxed) && entity.water_height.load() > 0.25;
        in_water || entity.touching_lava.load(Relaxed)
    }
}

impl Goal for FoxFloatGoal {
    fn tick_reach(&self, _mob: &dyn Mob, _running: bool) -> Option<GoalReach> {
        Some(GoalReach::default())
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        mob.get_mob_entity()
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_can_float(true);
        Self::is_in_floatable_fluid(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        Self::is_in_floatable_fluid(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        if let Some(fox) = as_fox(mob) {
            fox.clear_states();
        }
    }

    fn tick(&mut self, mob: &dyn Mob) {
        if mob.get_random().random::<f32>() < 0.8 {
            mob.get_mob_entity()
                .jump_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .jump();
        }
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn controls(&self) -> Controls {
        Controls::JUMP
    }
}

/// Vanilla `FoxBreedGoal`: clears temporary states on both the fox and its breeding partner.
pub struct FoxBreedGoal {
    inner: Box<BreedGoal>,
}

impl FoxBreedGoal {
    #[must_use]
    pub fn new(speed: f64) -> Self {
        Self {
            inner: BreedGoal::new(speed),
        }
    }
}

impl Goal for FoxBreedGoal {
    fn tick_reach(&self, mob: &dyn Mob, running: bool) -> Option<GoalReach> {
        self.inner.tick_reach(mob, running)
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        self.inner.can_start(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.inner.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        if let Some(fox) = as_fox(mob) {
            fox.clear_states();
        }
        if let Some(partner) = self.inner.partner()
            && let Some(partner_fox) = partner.cast_any().downcast_ref::<FoxEntity>()
        {
            partner_fox.clear_states();
        }
        self.inner.start(mob);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.inner.stop(mob);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.inner.tick(mob);
    }

    fn controls(&self) -> Controls {
        self.inner.controls()
    }
}

/// Vanilla `FoxMeleeAttackGoal`: bites without a swing, never from a sitting or crouched pose.
pub fn melee_attack(speed: f64) -> FoxGoal<MeleeAttackGoal> {
    FoxGoal::new(MeleeAttackGoal::new(speed, true).performing(bite))
        .start_if(|fox| {
            !fox.is_sitting() && !fox.is_sleeping() && !fox.is_crouching() && !fox.is_faceplanted()
        })
        .on_start(|fox| fox.set_interested(false))
}

fn bite(mob: &dyn Mob, target: &dyn EntityBase) {
    if mob.get_mob_entity().try_attack(mob.get_entity(), target) {
        mob.on_attack(target);
    }
    mob.get_entity().play_sound(Sound::EntityFoxBite);
}

fn look_at(mob: &dyn Mob, target: &Arc<dyn EntityBase>, max_yaw: f32, max_pitch: f32) {
    mob.get_mob_entity()
        .look_control
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .look_at_entity_with_range(target, max_yaw, max_pitch);
}

fn stop_navigation(mob: &dyn Mob) {
    mob.get_mob_entity().steered().navigator().stop();
}

fn living_target(mob: &dyn Mob) -> Option<Arc<dyn EntityBase>> {
    mob.get_mob_entity()
        .get_target()
        .filter(|target| target.get_entity().is_alive())
}

/// Vanilla `Fox.isPathClear`: room to leap at six points along the way.
pub fn is_path_clear(mob: &dyn Mob, target: &dyn EntityBase) -> bool {
    let entity = mob.get_entity();
    let fox = entity.pos.load();
    let target = target.get_entity().pos.load();
    let zdiff = target.z - fox.z;
    let xdiff = target.x - fox.x;
    let world = entity.world.load();
    (0..6u8).all(|i| {
        let step = f64::from(f32::from(i) / 6.0);
        let (x, z) = if xdiff == 0.0 {
            (0.0, zdiff * step)
        } else if zdiff == 0.0 {
            (xdiff * step, 0.0)
        } else {
            let slope = zdiff / xdiff;
            let z = zdiff * step;
            (z / slope, z)
        };
        (1..4u8).all(|j| {
            let pos = BlockPos::floored(fox.x + x, fox.y + f64::from(j), fox.z + z);
            world.get_block_state(&pos).replaceable()
        })
    })
}

/// Shared helper mirroring `FoxBehaviorGoal.hasShelter()`.
pub(super) fn has_shelter(mob: &dyn Mob) -> bool {
    let entity = mob.get_entity();
    let pos = entity.pos.load();
    let check_pos = BlockPos::floored(pos.x, entity.bounding_box.load().max.y, pos.z);
    !entity.world.load().can_see_sky(&check_pos) && mob.get_walk_target_value(&check_pos) >= 0.0
}

fn is_sleeping_entity(candidate: &dyn EntityBase) -> bool {
    candidate.get_entity().pose.load() == EntityPose::Sleeping
        || candidate.get_player().is_some_and(Player::is_sleeping)
        || candidate
            .get_mob()
            .and_then(as_fox)
            .is_some_and(FoxEntity::is_sleeping)
}

/// Vanilla `FoxAlertableEntitiesSelector`.
fn is_alertable_entity(fox: &FoxEntity, candidate: &dyn EntityBase) -> bool {
    let candidate_entity = candidate.get_entity();
    let entity_type = candidate_entity.entity_type;
    if entity_type == &EntityType::FOX {
        return false;
    }
    if entity_type == &EntityType::CHICKEN
        || entity_type == &EntityType::RABBIT
        || TargetMatch::Monster.matches(entity_type)
    {
        return true;
    }
    if let Some(tamable) = candidate.get_mob().and_then(Mob::as_tamable) {
        return !tamable.is_tame();
    }
    if let Some(player) = candidate.get_player()
        && (player.is_spectator() || player.is_creative())
    {
        return false;
    }
    if fox.trusts(candidate_entity.entity_uuid) {
        return false;
    }
    !is_sleeping_entity(candidate) && !candidate_entity.is_sneaking()
}

/// Shared helper mirroring `FoxBehaviorGoal.alertable()`.
pub(super) fn alertable(mob: &dyn Mob, fox: &FoxEntity) -> bool {
    let entity = mob.get_entity();
    let world = entity.world.load();
    let area = entity.bounding_box.load().expand(12.0, 6.0, 12.0);
    let predicate = TargetPredicate::create_attackable()
        .ignore_visibility()
        .set_base_max_distance(12.0);
    world.get_all_at_box(&area).into_iter().any(|candidate| {
        candidate.get_living_entity().is_some()
            && is_alertable_entity(fox, candidate.as_ref())
            && predicate.test(&world, Some(mob), candidate.as_ref())
    })
}

/// Vanilla `DefendTrustedTargetGoal`: attacks whatever last hurt the first trusted entity found.
pub struct DefendTrustedTargetGoal {
    track_target_goal: TrackTargetGoal,
    target_predicate: TargetPredicate,
    trusted: Option<Weak<dyn EntityBase>>,
    attacker: Option<Weak<dyn EntityBase>>,
    timestamp: i32,
}

impl DefendTrustedTargetGoal {
    #[must_use]
    pub fn new() -> Self {
        Self {
            track_target_goal: TrackTargetGoal::with_default(false),
            target_predicate: TargetPredicate::create_attackable(),
            trusted: None,
            attacker: None,
            timestamp: 0,
        }
    }

    /// Vanilla `TRUSTED_TARGET_SELECTOR` and the untrusted check.
    fn is_valid_attacker(fox: &FoxEntity, attacker: &dyn EntityBase) -> bool {
        attacker.get_living_entity().is_some_and(|living| {
            living.last_attacking_id.load(Relaxed) != 0
                && living.last_attack_time.load(Relaxed)
                    < living.entity.tick_count.load(Relaxed) + 600
        }) && !fox.trusts(attacker.get_entity().entity_uuid)
    }
}

impl Goal for DefendTrustedTargetGoal {
    fn tick_reach(&self, mob: &dyn Mob, running: bool) -> Option<GoalReach> {
        let mut links = Vec::new();
        if let Some(trusted) = self.trusted.as_ref().and_then(Weak::upgrade) {
            links.push(trusted.get_entity().entity_id);
        }
        if let Some(attacker) = self.attacker.as_ref().and_then(Weak::upgrade) {
            links.push(attacker.get_entity().entity_id);
        }
        if let Some(target) = mob.get_mob_entity().get_target() {
            links.push(target.get_entity().entity_id);
        }
        if !running && let Some(fox) = as_fox(mob) {
            let world = mob.get_entity().world.load();
            for uuid in fox.trusted.load().into_iter().flatten() {
                if let Some(trusted) = find_by_uuid(&world, uuid) {
                    links.push(trusted.get_entity().entity_id);
                    if let Some(living) = trusted.get_living_entity()
                        && let Some(hurt_by) = living.get_last_hurt_by_mob_id()
                    {
                        links.push(hurt_by);
                    }
                }
            }
        }
        Some(GoalReach {
            links,
            ..GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        if mob.get_random().random_range(0..to_goal_ticks(10)) != 0 {
            return false;
        }
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        let world = mob.get_entity().world.load();
        let Some(trusted) = fox.trusted.load().into_iter().flatten().find_map(|uuid| {
            find_by_uuid(&world, uuid).filter(|entity| entity.get_living_entity().is_some())
        }) else {
            return false;
        };
        let Some(living) = trusted.get_living_entity() else {
            return false;
        };
        let timestamp = living.get_last_hurt_by_mob_timestamp();
        let attacker = living.get_last_hurt_by_mob();
        self.trusted = Some(Arc::downgrade(&trusted));
        self.attacker = attacker.as_ref().map(Arc::downgrade);
        if timestamp == self.timestamp {
            return false;
        }
        let Some(attacker) = attacker else {
            return false;
        };
        self.target_predicate.base_max_distance =
            self.track_target_goal.follow_range(mob.get_mob_entity());
        Self::is_valid_attacker(fox, attacker.as_ref())
            && self.track_target_goal.can_track(
                mob,
                Some(attacker.as_ref()),
                &self.target_predicate,
            )
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.track_target_goal.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.track_target_goal.start_targeting(
            mob,
            self.attacker.as_ref().and_then(Weak::upgrade),
            TargetReason::TargetAttackedOwner,
        );
        if let Some(trusted) = self.trusted.as_ref().and_then(Weak::upgrade)
            && let Some(living) = trusted.get_living_entity()
        {
            self.timestamp = living.get_last_hurt_by_mob_timestamp();
        }
        if let Some(fox) = as_fox(mob) {
            fox.get_entity().play_sound(Sound::EntityFoxAggro);
            fox.set_defending(true);
            fox.set_sleeping(false);
        }
        self.track_target_goal.start(mob);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.trusted = None;
        self.attacker = None;
        self.track_target_goal.stop(mob);
    }

    fn controls(&self) -> Controls {
        self.track_target_goal.controls()
    }
}

/// Vanilla `FaceplantGoal`: stuck head first in snow for 40 ticks.
#[derive(Default)]
pub struct FaceplantGoal {
    countdown: i32,
}

impl Goal for FaceplantGoal {
    fn tick_reach(&self, _mob: &dyn Mob, _running: bool) -> Option<GoalReach> {
        Some(GoalReach::default())
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        as_fox(mob).is_some_and(FoxEntity::is_faceplanted)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.can_start(mob) && self.countdown > 0
    }

    fn start(&mut self, _mob: &dyn Mob) {
        self.countdown = self.get_tick_count(40);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if let Some(fox) = as_fox(mob) {
            fox.set_faceplanted(false);
        }
    }

    fn tick(&mut self, _mob: &dyn Mob) {
        self.countdown -= 1;
    }

    fn controls(&self) -> Controls {
        Controls::LOOK | Controls::JUMP | Controls::MOVE
    }
}

/// Within this squared distance the fox stops and crouches.
const STALK_DISTANCE_SQ: f64 = 36.0;

/// Vanilla `StalkPreyGoal`: sneaks up on chickens and rabbits, then crouches to pounce.
#[derive(Default)]
pub struct StalkPreyGoal;

impl StalkPreyGoal {
    fn crouch(mob: &dyn Mob, fox: &FoxEntity) {
        fox.set_interested(true);
        fox.set_crouching(true);
        stop_navigation(mob);
    }
}

impl Goal for StalkPreyGoal {
    fn tick_reach(&self, mob: &dyn Mob, running: bool) -> Option<GoalReach> {
        let target = living_target(mob);
        let speed = if running || target.is_some() {
            1.5
        } else {
            0.0
        };
        Some(GoalReach {
            speed,
            links: target
                .map(|t| t.get_entity().entity_id)
                .into_iter()
                .collect(),
            ..GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        if fox.is_sleeping() {
            return false;
        }
        let Some(target) = living_target(mob) else {
            return false;
        };
        let target_entity = target.get_entity();
        let prey = target_entity.entity_type == &EntityType::CHICKEN
            || target_entity.entity_type == &EntityType::RABBIT;
        prey && mob
            .get_entity()
            .pos
            .load()
            .squared_distance_to_vec(&target_entity.pos.load())
            > STALK_DISTANCE_SQ
            && !fox.is_crouching()
            && !fox.is_interested()
            && !mob.get_mob_entity().living_entity.jumping.load(Relaxed)
    }

    fn start(&mut self, mob: &dyn Mob) {
        if let Some(fox) = as_fox(mob) {
            fox.set_sitting(false);
            fox.set_faceplanted(false);
        }
    }

    fn stop(&mut self, mob: &dyn Mob) {
        let Some(fox) = as_fox(mob) else {
            return;
        };
        match mob.get_mob_entity().get_target() {
            Some(target) if is_path_clear(mob, target.as_ref()) => {
                Self::crouch(mob, fox);
                look_at(
                    mob,
                    &target,
                    mob.get_max_head_rotation(),
                    mob.get_max_look_pitch_change(),
                );
            }
            _ => {
                fox.set_interested(false);
                fox.set_crouching(false);
            }
        }
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let (Some(fox), Some(target)) = (as_fox(mob), mob.get_mob_entity().get_target()) else {
            return;
        };
        look_at(
            mob,
            &target,
            mob.get_max_head_rotation(),
            mob.get_max_look_pitch_change(),
        );
        let pos = mob.get_entity().pos.load();
        let target_pos = target.get_entity().pos.load();
        if pos.squared_distance_to_vec(&target_pos) <= STALK_DISTANCE_SQ {
            Self::crouch(mob, fox);
        } else {
            mob.get_mob_entity()
                .steered()
                .navigator()
                .set_progress(NavigatorGoal::new(pos, target_pos, 1.5));
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK
    }
}

/// Vanilla `FoxPounceGoal`: the leap from a full crouch, nose first into snow when it lands there.
#[derive(Default)]
pub struct PounceGoal;

impl PounceGoal {
    /// Pitch follows the leap's arc, then levels out once it is flat.
    fn tilt(mob: &dyn Mob) {
        let entity = mob.get_entity();
        let movement = entity.velocity.load();
        let pitch = entity.pitch.load();
        if movement.y * movement.y < f64::from(0.03f32) && pitch != 0.0 {
            entity.set_pitch(rot_lerp(0.2, pitch, 0.0));
            return;
        }
        let direction = movement.horizontal_length();
        let jumping = mob.get_mob_entity().living_entity.jumping.load(Relaxed);
        let upwards_bias = if jumping && movement.y > 0.0 {
            6.5
        } else {
            1.0
        };
        let biased_y = movement.y * upwards_bias;
        let len = direction.hypot(biased_y);
        if len > f64::from(1.0e-5f32) {
            let rotation = signum(-biased_y) * (direction / len).acos() * f64::from(180.0f32)
                / f64::from(std::f32::consts::PI);
            entity.set_pitch(rotation as f32);
        }
    }
}

impl Goal for PounceGoal {
    fn tick_reach(&self, mob: &dyn Mob, _running: bool) -> Option<GoalReach> {
        Some(GoalReach {
            links: living_target(mob)
                .map(|t| t.get_entity().entity_id)
                .into_iter()
                .collect(),
            ..GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        if !fox.is_fully_crouched() {
            return false;
        }
        // Vanilla also compares the target's motion and facing direction, always equal for mobs.
        let Some(target) = living_target(mob) else {
            return false;
        };
        let clear = is_path_clear(mob, target.as_ref());
        if !clear {
            fox.set_crouching(false);
            fox.set_interested(false);
        }
        clear
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        if living_target(mob).is_none() {
            return false;
        }
        let entity = mob.get_entity();
        let dy = entity.velocity.load().y;
        let landed = dy * dy < f64::from(0.05f32)
            && entity.pitch.load().abs() < 15.0
            && entity.on_ground.load(Relaxed);
        !landed && !fox.is_faceplanted()
    }

    fn can_stop(&self) -> bool {
        false
    }

    fn start(&mut self, mob: &dyn Mob) {
        mob.get_mob_entity()
            .living_entity
            .jumping
            .store(true, Relaxed);
        if let Some(fox) = as_fox(mob) {
            fox.set_pouncing(true);
            fox.set_interested(false);
        }
        if let Some(target) = mob.get_mob_entity().get_target() {
            look_at(mob, &target, 60.0, 30.0);
            let entity = mob.get_entity();
            let offset = target.get_entity().pos.load() - entity.pos.load();
            let length = offset.length();
            let direction = if length < f64::from(1.0e-5f32) {
                Vector3::default()
            } else {
                offset / length
            };
            entity.set_velocity(
                entity.velocity.load() + Vector3::new(direction.x * 0.8, 0.9, direction.z * 0.8),
            );
        }
        stop_navigation(mob);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if let Some(fox) = as_fox(mob) {
            fox.set_crouching(false);
            fox.crouch_amount.store(0.0);
            fox.set_interested(false);
            fox.set_pouncing(false);
        }
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(fox) = as_fox(mob) else {
            return;
        };
        let target = mob.get_mob_entity().get_target();
        if let Some(target) = &target {
            look_at(mob, target, 60.0, 30.0);
        }
        if !fox.is_faceplanted() {
            Self::tilt(mob);
        }

        let entity = mob.get_entity();
        if let Some(target) = target {
            let offset = entity.pos.load() - target.get_entity().pos.load();
            let (x, y, z) = (offset.x as f32, offset.y as f32, offset.z as f32);
            if (x * x + y * y + z * z).sqrt() <= 2.0 {
                if mob.get_mob_entity().try_attack(entity, target.as_ref()) {
                    mob.on_attack(target.as_ref());
                }
                return;
            }
        }
        let world = entity.world.load();
        if entity.pitch.load() > 0.0
            && entity.on_ground.load(Relaxed)
            && entity.velocity.load().y as f32 != 0.0
            && world.get_block(&entity.block_pos.load()).id == Block::SNOW.id
        {
            entity.set_pitch(60.0);
            mob.set_mob_target(None, TargetReason::Unknown);
            fox.set_faceplanted(true);
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::JUMP
    }
}

/// Vanilla `SeekShelterGoal` (`Fox` inner class extending `FleeSunGoal`).
pub struct SeekShelterGoal {
    speed_modifier: f64,
    interval: i32,
    wanted: Option<Vector3<f64>>,
}

impl SeekShelterGoal {
    #[must_use]
    pub const fn new(speed_modifier: f64) -> Self {
        Self {
            speed_modifier,
            interval: to_goal_ticks(100),
            wanted: None,
        }
    }

    fn find_hide_pos(mob: &dyn Mob) -> Option<Vector3<f64>> {
        let entity = mob.get_entity();
        let world = entity.world.load();
        let pos = entity.block_pos.load();
        let mut rng = mob.get_random();
        for _ in 0..10 {
            let check_pos = BlockPos::new(
                pos.0.x + rng.random_range(0..20) - 10,
                pos.0.y + rng.random_range(0..6) - 3,
                pos.0.z + rng.random_range(0..20) - 10,
            );
            if !world.can_see_sky(&check_pos) && mob.get_walk_target_value(&check_pos) < 0.0 {
                return Some(Vector3::new(
                    f64::from(check_pos.0.x) + 0.5,
                    f64::from(check_pos.0.y),
                    f64::from(check_pos.0.z) + 0.5,
                ));
            }
        }
        None
    }

    fn set_wanted_pos(&mut self, mob: &dyn Mob) -> bool {
        self.wanted = Self::find_hide_pos(mob);
        self.wanted.is_some()
    }
}

impl Goal for SeekShelterGoal {
    fn tick_reach(&self, mob: &dyn Mob, running: bool) -> Option<GoalReach> {
        let can_search = !running
            && as_fox(mob).is_some_and(|fox| !fox.is_sleeping())
            && mob.get_mob_entity().get_target().is_none();
        Some(GoalReach {
            speed: if running || can_search {
                self.speed_modifier
            } else {
                0.0
            },
            ..GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        if fox.is_sleeping() || mob.get_mob_entity().get_target().is_some() {
            return false;
        }
        let entity = mob.get_entity();
        let world = entity.world.load();
        let pos = entity.block_pos.load();
        if is_thundering(&world) && world.can_see_sky(&pos) {
            return self.set_wanted_pos(mob);
        }
        if self.interval > 0 {
            self.interval -= 1;
            return false;
        }
        self.interval = 100;
        world.is_bright_outside()
            && world.can_see_sky(&pos)
            && !world.is_village(&pos)
            && self.set_wanted_pos(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        !mob.is_navigator_idle()
    }

    fn start(&mut self, mob: &dyn Mob) {
        if let Some(fox) = as_fox(mob) {
            fox.clear_states();
        }
        if let Some(wanted) = self.wanted.take() {
            let pos = mob.get_entity().pos.load();
            mob.get_mob_entity()
                .steered()
                .navigator()
                .set_progress(NavigatorGoal::new(pos, wanted, self.speed_modifier));
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }
}

/// Vanilla `SleepGoal`: naps during the day in shelter when nothing alertable is nearby.
pub struct SleepGoal {
    countdown: i32,
}

impl SleepGoal {
    const WAIT_TIME_BEFORE_SLEEP: i32 = to_goal_ticks(140);

    #[must_use]
    pub fn new() -> Self {
        Self {
            countdown: rand::rng().random_range(0..Self::WAIT_TIME_BEFORE_SLEEP),
        }
    }

    fn can_sleep(&mut self, mob: &dyn Mob, fox: &FoxEntity) -> bool {
        if self.countdown > 0 {
            self.countdown -= 1;
            return false;
        }
        let entity = mob.get_entity();
        let world = entity.world.load();
        let in_powder_snow =
            entity.was_in_powder_snow.load(Relaxed) || entity.is_in_powder_snow.load(Relaxed);
        world.is_bright_outside() && has_shelter(mob) && !alertable(mob, fox) && !in_powder_snow
    }
}

impl Default for SleepGoal {
    fn default() -> Self {
        Self::new()
    }
}

impl Goal for SleepGoal {
    fn tick_reach(&self, _mob: &dyn Mob, _running: bool) -> Option<GoalReach> {
        Some(GoalReach {
            entities: 12.0,
            players: 12.0,
            ..GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        let input = mob.get_mob_entity().living_entity.movement_input.load();
        if input.x != 0.0 || input.y != 0.0 || input.z != 0.0 {
            return false;
        }
        self.can_sleep(mob, fox) || fox.is_sleeping()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        as_fox(mob).is_some_and(|fox| self.can_sleep(mob, fox))
    }

    fn start(&mut self, mob: &dyn Mob) {
        if let Some(fox) = as_fox(mob) {
            fox.set_sitting(false);
            fox.set_crouching(false);
            fox.set_interested(false);
            fox.set_sleeping(true);
        }
        let mob_entity = mob.get_mob_entity();
        mob_entity.living_entity.jumping.store(false, Relaxed);
        stop_navigation(mob);
        let pos = mob.get_entity().pos.load();
        mob_entity
            .steered()
            .move_control()
            .set_wanted_position(pos.x, pos.y, pos.z, 0.0);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.countdown = mob
            .get_random()
            .random_range(0..Self::WAIT_TIME_BEFORE_SLEEP);
        if let Some(fox) = as_fox(mob) {
            fox.clear_states();
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK | Controls::JUMP
    }
}

/// Vanilla `PerchAndSearchGoal`: sits and peers around in random directions.
#[derive(Default)]
pub struct PerchAndSearchGoal {
    rel_x: f64,
    rel_z: f64,
    look_time: i32,
    looks_remaining: i32,
}

impl PerchAndSearchGoal {
    fn reset_look(&mut self, mob: &dyn Mob) {
        let mut rng = mob.get_random();
        let angle = TAU * rng.random::<f64>();
        self.rel_x = angle.cos();
        self.rel_z = angle.sin();
        self.look_time = self.get_tick_count(80 + rng.random_range(0..20));
    }
}

impl Goal for PerchAndSearchGoal {
    fn tick_reach(&self, _mob: &dyn Mob, _running: bool) -> Option<GoalReach> {
        Some(GoalReach {
            entities: 12.0,
            players: 12.0,
            ..GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        let mob_entity = mob.get_mob_entity();
        mob_entity.living_entity.get_last_hurt_by_mob().is_none()
            && mob.get_random().random::<f32>() < 0.02
            && !fox.is_sleeping()
            && mob_entity.get_target().is_none()
            && mob.is_navigator_idle()
            && !alertable(mob, fox)
            && !fox.is_pouncing()
            && !fox.is_crouching()
    }

    fn should_continue(&mut self, _mob: &dyn Mob) -> bool {
        self.looks_remaining > 0
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.reset_look(mob);
        self.looks_remaining = 2 + mob.get_random().random_range(0..3);
        if let Some(fox) = as_fox(mob) {
            fox.set_sitting(true);
        }
        stop_navigation(mob);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if let Some(fox) = as_fox(mob) {
            fox.set_sitting(false);
        }
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.look_time -= 1;
        if self.look_time <= 0 {
            self.looks_remaining -= 1;
            self.reset_look(mob);
        }
        let entity = mob.get_entity();
        let pos = entity.pos.load();
        mob.get_mob_entity()
            .look_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .look_at_with_range(
                pos.x + self.rel_x,
                entity.get_eye_y(),
                pos.z + self.rel_z,
                mob.get_max_head_rotation(),
                mob.get_max_look_pitch_change(),
            );
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK
    }
}

/// Vanilla `FoxStrollThroughVillageGoal`: strolls toward nearby villages at night when idle.
pub struct FoxStrollThroughVillageGoal {
    inner: StrollThroughVillageGoal,
}

impl FoxStrollThroughVillageGoal {
    #[must_use]
    pub const fn new(_search_radius: i32, interval: i32) -> Self {
        Self {
            inner: StrollThroughVillageGoal::new(interval),
        }
    }

    fn can_fox_move(mob: &dyn Mob) -> bool {
        as_fox(mob).is_some_and(|fox| {
            !fox.is_sleeping()
                && !fox.is_sitting()
                && !fox.is_defending()
                && mob.get_mob_entity().get_target().is_none()
        })
    }
}

impl Goal for FoxStrollThroughVillageGoal {
    fn tick_reach(&self, mob: &dyn Mob, running: bool) -> Option<GoalReach> {
        self.inner.tick_reach(mob, running)
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        self.inner.can_start(mob) && Self::can_fox_move(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.inner.should_continue(mob) && Self::can_fox_move(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        if let Some(fox) = as_fox(mob) {
            fox.clear_states();
        }
        self.inner.start(mob);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.inner.tick(mob);
    }

    fn controls(&self) -> Controls {
        self.inner.controls()
    }
}

struct FoxEatBerriesTarget;

static EAT_BERRIES_TARGET: FoxEatBerriesTarget = FoxEatBerriesTarget;

impl MoveToTargetPos for FoxEatBerriesTarget {
    fn is_target_pos(&self, world: &World, block_pos: BlockPos) -> bool {
        let (block, state_id) = world.get_block_and_state_id(&block_pos);
        (block == &Block::SWEET_BERRY_BUSH
            && NetherWartLikeProperties::from_state_id(state_id).age >= 2)
            || CaveVinesBlock::has_glow_berries(block, state_id)
    }

    fn get_desired_distance_to_target(&self) -> f64 {
        2.0
    }

    fn should_recalculate_path(&self, trying_time: i32) -> bool {
        trying_time % 100 == 0
    }
}

/// Vanilla `FoxEatBerriesGoal`: seeks sweet berry bushes and cave vines and harvests berries.
pub struct FoxEatBerriesGoal {
    inner: MoveToTargetPosGoal<FoxEatBerriesTarget>,
    ticks_waited: i32,
}

impl FoxEatBerriesGoal {
    const WAIT_TICKS: i32 = 40;

    #[must_use]
    pub fn new(speed: f64, search_range: i32, vertical_search_range: i32) -> Self {
        Self {
            inner: MoveToTargetPosGoal::new(
                ParentHandle::from_static(&EAT_BERRIES_TARGET),
                speed,
                search_range,
                vertical_search_range,
            ),
            ticks_waited: 0,
        }
    }

    fn pick_sweet_berries(
        mob: &dyn Mob,
        world: &Arc<World>,
        pos: BlockPos,
        state_id: BlockStateId,
    ) {
        let mut props = NetherWartLikeProperties::from_state_id(state_id);
        let age = props.age;
        props.age = 1;
        let mut count = 1 + mob.get_random().random_range(0..2) + i32::from(age == 3);
        let mob_entity = mob.get_mob_entity();
        if mob_entity.is_slot_empty(&EquipmentSlot::MAIN_HAND) {
            mob_entity.set_item_slot(
                &EquipmentSlot::MAIN_HAND,
                ItemStack::new(1, &Item::SWEET_BERRIES),
            );
            count -= 1;
        }
        if count > 0 {
            world.drop_stack(&pos, ItemStack::new(count as u8, &Item::SWEET_BERRIES));
        }
        mob.get_entity()
            .play_sound(Sound::BlockSweetBerryBushPickBerries);
        world.set_block_state(
            &pos,
            props.to_state_id(&Block::SWEET_BERRY_BUSH),
            BlockFlags::NOTIFY_LISTENERS,
        );
        world.emit_game_event_with_context(
            GameEvent::BlockChange.name(),
            pos.to_centered_f64(),
            &GameEventContext {
                source_entity: Some(mob.get_entity()),
            },
        );
    }

    fn on_reached_target(&self, mob: &dyn Mob) {
        let world = mob.get_entity().world.load_full();
        if !world.level_info.load().game_rules.mob_griefing {
            return;
        }
        let target_pos = self.inner.target_pos;
        let (block, state_id) = world.get_block_and_state_id(&target_pos);
        if block == &Block::SWEET_BERRY_BUSH {
            Self::pick_sweet_berries(mob, &world, target_pos, state_id);
        } else if CaveVinesBlock::has_glow_berries(block, state_id) {
            CaveVinesBlock::pick_berries(&world, &target_pos, Some(mob.get_entity()));
        }
    }
}

impl Goal for FoxEatBerriesGoal {
    fn tick_reach(&self, _mob: &dyn Mob, _running: bool) -> Option<GoalReach> {
        Some(GoalReach {
            speed: self.inner.speed,
            changes_blocks: true,
            ..GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        as_fox(mob).is_some_and(|fox| !fox.is_sleeping()) && self.inner.can_start(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.inner.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.ticks_waited = 0;
        if let Some(fox) = as_fox(mob) {
            fox.set_sitting(false);
        }
        self.inner.start(mob);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        if self.inner.is_reached_target() {
            if self.ticks_waited >= Self::WAIT_TICKS {
                self.on_reached_target(mob);
            } else {
                self.ticks_waited += 1;
            }
        } else if mob.get_random().random::<f32>() < 0.05 {
            mob.get_entity().play_sound(Sound::EntityFoxSniff);
        }
        self.inner.tick(mob);
    }

    fn should_run_every_tick(&self) -> bool {
        self.inner.should_run_every_tick()
    }

    fn controls(&self) -> Controls {
        self.inner.controls()
    }
}

/// Vanilla `FoxSearchForItemsGoal`: walks toward reachable ground items when the mouth is empty.
#[derive(Default)]
pub struct FoxSearchForItemsGoal;

impl FoxSearchForItemsGoal {
    const SPEED: f64 = 1.2;

    fn find_first_item(mob: &dyn Mob) -> Option<Arc<dyn EntityBase>> {
        let entity = mob.get_entity();
        let world = entity.world.load();
        let area = entity.bounding_box.load().expand(8.0, 8.0, 8.0);
        world
            .get_entities_of_type_at_box(&area, |entity_type| entity_type == &EntityType::ITEM)
            .into_iter()
            .find(|candidate| {
                candidate.get_item_entity().is_some_and(|item| {
                    item.get_pickup_delay() == 0 && item.get_entity().is_alive()
                })
            })
    }

    fn move_to_item(mob: &dyn Mob) {
        let mob_entity = mob.get_mob_entity();
        if mob_entity.is_slot_empty(&EquipmentSlot::MAIN_HAND)
            && let Some(item) = Self::find_first_item(mob)
        {
            mob_entity
                .steered()
                .navigator()
                .set_progress(NavigatorGoal::new(
                    mob.get_entity().pos.load(),
                    item.get_entity().pos.load(),
                    Self::SPEED,
                ));
        }
    }
}

impl Goal for FoxSearchForItemsGoal {
    fn tick_reach(&self, _mob: &dyn Mob, _running: bool) -> Option<GoalReach> {
        Some(GoalReach {
            entities: 8.0,
            speed: Self::SPEED,
            ..GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        let mob_entity = mob.get_mob_entity();
        if !mob_entity.is_slot_empty(&EquipmentSlot::MAIN_HAND)
            || mob_entity.get_target().is_some()
            || mob_entity.living_entity.get_last_hurt_by_mob().is_some()
            || !fox.can_move()
            || mob.get_random().random_range(0..to_goal_ticks(10)) != 0
        {
            return false;
        }
        Self::find_first_item(mob).is_some() && mob_entity.is_slot_empty(&EquipmentSlot::MAIN_HAND)
    }

    fn start(&mut self, mob: &dyn Mob) {
        Self::move_to_item(mob);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        Self::move_to_item(mob);
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }
}
