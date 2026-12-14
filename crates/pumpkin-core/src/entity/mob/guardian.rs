use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};
use std::sync::{Arc, Weak};

use pumpkin_data::entity::EntityType;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{damage::DamageType, sound::Sound, tracked_data};
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::control::guardian_move_control::GuardianMoveControl;
use crate::entity::ai::pathfinder::{Navigator, node::PathType};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::breath::MAX_AIR;
use crate::entity::custom_sound::CustomSound;
use crate::entity::living::LivingEntity;
use crate::entity::mob::elder_guardian;
use crate::entity::mob::spawn::SpawnRuleLevel;
use crate::entity::passive::abstract_fish::{SINK_SPEED, WATER_FRICTION};
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        Controls,
        guardian_attack::{GuardianAttackGoal, MIN_TARGET_DISTANCE_SQ},
        look_around::RandomLookAroundGoal,
        look_at_entity::LookAtEntityGoal,
        move_towards_restriction::MoveTowardsRestrictionGoal,
        wander_around::WanderAroundGoal,
    },
    mob::{Mob, MobEntity},
};
use crate::world::World;

const STROLL_INTERVAL: i32 = 80;
const ELDER_STROLL_INTERVAL: i32 = 400;
const AMBIENT_SOUND_INTERVAL: i32 = 160;
const MAX_HEAD_X_ROT: f32 = 180.0;
const WATER_ACCELERATION: f32 = 0.1;
const FLOP_HORIZONTAL: f32 = 0.4;
const FLOP_VERTICAL: f64 = 0.5;
const THORNS_DAMAGE: f32 = 2.0;

const GUARDIAN_PREY: TargetMatch = TargetMatch::AnyOf(&[
    &EntityType::PLAYER,
    &EntityType::SQUID,
    &EntityType::GLOW_SQUID,
    &EntityType::AXOLOTL,
]);

/// Vanilla `GuardianAttackSelector`: nothing within 3 blocks.
fn outside_melee_range(hunter: &dyn Mob, target: &LivingEntity, _world: &World) -> bool {
    let hunter_pos = hunter.get_mob_entity().living_entity.entity.pos.load();
    target
        .entity
        .pos
        .load()
        .squared_distance_to_vec(&hunter_pos)
        > MIN_TARGET_DISTANCE_SQ
}

const GUARDIAN_HUNTS: &[Hunt] = &[Hunt::new(1, GUARDIAN_PREY, true).matching(outside_melee_range)];

/// What the goals and the move control share with the guardian.
#[derive(Default)]
pub struct GuardianState {
    moving: AtomicBool,
    attack_target: AtomicI32,
    /// Vanilla `randomStrollGoal.trigger()`.
    pub stroll_trigger: Arc<AtomicBool>,
}

impl GuardianState {
    pub fn set_moving(&self, entity: &Entity, moving: bool) {
        if self.moving.swap(moving, Relaxed) != moving {
            entity.set_synced_data(tracked_data::guardian::DATA_ID_MOVING, moving);
        }
    }

    pub fn has_active_attack_target(&self) -> bool {
        self.attack_target.load(Relaxed) != 0
    }

    /// `0` clears the beam.
    pub fn set_attack_target(&self, entity: &Entity, target_id: i32) {
        if self.attack_target.swap(target_id, Relaxed) != target_id {
            entity.set_synced_data(
                tracked_data::guardian::DATA_ID_ATTACK_TARGET,
                VarInt(target_id),
            );
        }
    }
}

/// Vanilla `Guardian`, and `ElderGuardian` by entity type.
pub struct GuardianEntity {
    pub mob_entity: MobEntity,
    state: Arc<GuardianState>,
}

impl GuardianEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let is_elder = entity.entity_type == &EntityType::ELDER_GUARDIAN;
        let mut mob_entity = MobEntity::new(entity);
        let state = Arc::new(GuardianState::default());

        let navigator = mob_entity
            .navigator
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *navigator = Navigator::water_bound(false);
        navigator.set_pathfinding_malus(PathType::Water, 0.0);
        *mob_entity
            .move_control
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Box::new(GuardianMoveControl::new(state.clone()));
        if is_elder {
            mob_entity.set_persistence_required();
        }

        let mob_arc = Arc::new(Self { mob_entity, state });
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;
            let move_and_look = Controls::MOVE | Controls::LOOK;
            let stroll_interval = if is_elder {
                ELDER_STROLL_INTERVAL
            } else {
                STROLL_INTERVAL
            };

            goal_selector.add_goal(
                4,
                Box::new(GuardianAttackGoal::new(mob_arc.state.clone(), is_elder)),
            );
            goal_selector.add_goal(
                5,
                Box::new(MoveTowardsRestrictionGoal::new(1.0).with_controls(move_and_look)),
            );
            goal_selector.add_goal(
                7,
                Box::new(
                    WanderAroundGoal::with_interval(1.0, stroll_interval)
                        .with_controls(move_and_look)
                        .with_trigger(mob_arc.state.stroll_trigger.clone()),
                ),
            );
            goal_selector.add_goal(
                8,
                LookAtEntityGoal::with_default(mob_weak.clone(), &EntityType::PLAYER, 8.0),
            );
            goal_selector.add_goal(
                8,
                Box::new(LookAtEntityGoal::matching(
                    mob_weak,
                    TargetMatch::GUARDIAN_LIKE,
                    12.0,
                    0.01,
                    false,
                )),
            );
            goal_selector.add_goal(9, Box::new(RandomLookAroundGoal::default()));

            let target_selector = &mob_arc.mob_entity.target_selector;
            hunting::apply(target_selector, &mob_arc.mob_entity, GUARDIAN_HUNTS);
        };

        mob_arc
    }

    fn is_elder(&self) -> bool {
        self.get_entity().entity_type == &EntityType::ELDER_GUARDIAN
    }
}

impl CustomSound for GuardianEntity {
    fn hurt_sound(&self) -> Option<Sound> {
        let in_water = self.get_entity().is_in_water();
        Some(match (self.is_elder(), in_water) {
            (false, true) => Sound::EntityGuardianHurt,
            (false, false) => Sound::EntityGuardianHurtLand,
            (true, true) => Sound::EntityElderGuardianHurt,
            (true, false) => Sound::EntityElderGuardianHurtLand,
        })
    }

    fn death_sound(&self) -> Option<Sound> {
        let in_water = self.get_entity().is_in_water();
        Some(match (self.is_elder(), in_water) {
            (false, true) => Sound::EntityGuardianDeath,
            (false, false) => Sound::EntityGuardianDeathLand,
            (true, true) => Sound::EntityElderGuardianDeath,
            (true, false) => Sound::EntityElderGuardianDeathLand,
        })
    }
}

fn guardian_walk_target_value(
    level: &dyn SpawnRuleLevel,
    pos: &pumpkin_util::math::position::BlockPos,
) -> f32 {
    if level.get_fluid(pos).has_tag(&tag::Fluid::MINECRAFT_WATER) {
        10.0 + level.get_pathfinding_cost_from_light_levels(pos)
    } else {
        crate::entity::mob::monster_walk_target_value(level, pos)
    }
}

impl Mob for GuardianEntity {
    fn get_walk_target_value_in(
        &self,
        pos: &pumpkin_util::math::position::BlockPos,
        level: &dyn SpawnRuleLevel,
    ) -> f32 {
        guardian_walk_target_value(level, pos)
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn apply_mob_target(&self, target: Option<Arc<dyn EntityBase>>) {
        // A plugin can redirect a target drop straight to another living entity.
        let locked = self.state.attack_target.load(Relaxed);
        if locked != 0
            && target
                .as_ref()
                .is_some_and(|next| next.get_entity().entity_id != locked)
            && self.mob_entity.stored_target().is_some()
        {
            self.state.set_attack_target(self.get_entity(), 0);
        }
        self.mob_entity.set_target(target);
    }

    fn check_spawn_obstruction(&self, level: &dyn SpawnRuleLevel) -> bool {
        level.world().is_unobstructed(self.get_entity())
    }

    fn as_custom_sound(&self) -> Option<&dyn CustomSound> {
        Some(self)
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        let in_water = self.get_entity().is_in_water();
        Some(match (self.is_elder(), in_water) {
            (false, true) => Sound::EntityGuardianAmbient,
            (false, false) => Sound::EntityGuardianAmbientLand,
            (true, true) => Sound::EntityElderGuardianAmbient,
            (true, false) => Sound::EntityElderGuardianAmbientLand,
        })
    }

    fn get_ambient_sound_interval(&self) -> i32 {
        AMBIENT_SOUND_INTERVAL
    }

    fn get_max_look_pitch_change(&self) -> f32 {
        MAX_HEAD_X_ROT
    }

    fn player_tick_range(&self) -> f64 {
        // The elder's curse changes players this far away.
        if self.is_elder() {
            elder_guardian::EFFECT_RADIUS
        } else {
            0.0
        }
    }

    /// The server side of vanilla `Guardian.aiStep`.
    fn before_mob_ai_step(&self) {
        let entity = self.get_entity();
        if !self.mob_entity.living_entity.is_alive() {
            return;
        }
        if entity.is_in_water() {
            entity.set_air_supply(MAX_AIR);
        } else if entity.on_ground.load(Relaxed) {
            let mut rng = self.get_random();
            let hop = Vector3::new(
                f64::from((rng.random::<f32>() * 2.0 - 1.0) * FLOP_HORIZONTAL),
                FLOP_VERTICAL,
                f64::from((rng.random::<f32>() * 2.0 - 1.0) * FLOP_HORIZONTAL),
            );
            entity.velocity.store(entity.velocity.load() + hop);
            entity.yaw.store(rng.random::<f32>() * 360.0);
            entity.on_ground.store(false, Relaxed);
            entity.velocity_dirty.store(true, Relaxed);
        }
        if self.state.has_active_attack_target() {
            entity.yaw.store(entity.head_yaw.load());
        }
    }

    fn travel_in_water(&self, caller: &dyn EntityBase, _gravity: f64, _falling: bool) {
        let living = &self.mob_entity.living_entity;
        let entity = &living.entity;
        entity.update_velocity_from_input(
            living.movement_input.load(),
            f64::from(WATER_ACCELERATION),
        );
        living.make_move(caller);
        let mut velocity = entity.velocity.load() * WATER_FRICTION;
        if !self.state.moving.load(Relaxed) && self.mob_entity.get_target().is_none() {
            velocity.y -= SINK_SPEED;
        }
        entity.velocity.store(velocity);
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        if self.is_elder() {
            elder_guardian::custom_server_ai_step(self);
        }
    }

    /// The thorns part of vanilla `Guardian.hurtServer`, which runs before the damage is applied.
    fn pre_damage(&self, damage_type: DamageType, source: Option<&dyn EntityBase>) -> bool {
        if !self.state.moving.load(Relaxed)
            && !damage_type.has_tag(&tag::DamageType::MINECRAFT_AVOIDS_GUARDIAN_THORNS)
            && damage_type != DamageType::THORNS
            && let Some(attacker) = source
            && attacker.get_living_entity().is_some()
        {
            let guardian: &dyn EntityBase = self;
            attacker.damage_with_context(
                attacker,
                THORNS_DAMAGE,
                DamageType::THORNS,
                None,
                Some(guardian),
                Some(guardian),
            );
        }
        self.state.stroll_trigger.store(true, Relaxed);
        true
    }
}
