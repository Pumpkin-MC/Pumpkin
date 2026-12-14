use crate::entity::attributes::CancelledChange;
use crate::plugin::api::events::entity::{AttributeCause, AttributeMobCause};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Weak};

use pumpkin_data::BlockState;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::{EntityStatus, EntityType};
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::bedrock::server::ActorEventID;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;
use rand::RngExt;

use crate::entity::ageable::AgeableMob;
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::pathfinder::node::PathType;
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::living::LivingEntity;
use crate::entity::mob::spawn::SpawnRuleLevel;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        Controls, look_at_entity::LookAtEntityGoal, melee_attack::MeleeAttackGoal, swim::SwimGoal,
        wander_around::WanderAroundGoal,
    },
    mob::{
        Mob, MobEntity,
        patrol::{LongDistancePatrolGoal, PatrolData, PatrollingMonster},
        raider::{
            self, ObtainRaidLeaderBannerGoal, PathfindToRaidGoal, Raider, RaiderCelebrationGoal,
            RaiderData, RaiderMoveThroughVillageGoal,
        },
    },
    vehicle::boat::BoatEntity,
};
use crate::world::game_event::GameEventContext;

const BASE_MOVEMENT_SPEED: f64 = 0.3;
const ATTACK_MOVEMENT_SPEED: f64 = 0.35;
const ATTACK_DURATION: i32 = 10;
const STUNNED_DURATION: i32 = 40;
const ROAR_DURATION: i32 = 20;
const ROAR_EXECUTION_TICK: i32 = 10;
const ROAR_DAMAGE: f32 = 6.0;

const RAVAGER_HUNTS: &[Hunt] = &[
    Hunt::new(3, TargetMatch::Type(&EntityType::PLAYER), true),
    Hunt::new(4, TargetMatch::VILLAGER_LIKE, true).only_mobs(is_adult),
    Hunt::new(4, TargetMatch::Type(&EntityType::IRON_GOLEM), true),
];

fn is_adult(mob: &dyn Mob) -> bool {
    !mob.as_ageable().is_some_and(AgeableMob::is_baby)
}

pub struct RavagerEntity {
    pub mob_entity: MobEntity,
    pub raider_data: RaiderData,
    attack_tick: AtomicI32,
    stunned_tick: AtomicI32,
    roar_tick: AtomicI32,
    /// A speed change plugins cancelled, so it is not asked for again every tick.
    cancelled_speed: CancelledChange,
}

impl RavagerEntity {
    #[must_use]
    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_entity = MobEntity::new(entity);
        let ravager = Self {
            mob_entity,
            raider_data: RaiderData::default(),
            attack_tick: AtomicI32::new(0),
            stunned_tick: AtomicI32::new(0),
            roar_tick: AtomicI32::new(0),
            cancelled_speed: CancelledChange::new(),
        };
        let mob_arc = Arc::new(ravager);
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        mob_arc
            .mob_entity
            .steered()
            .navigator()
            .set_pathfinding_malus(PathType::Leaves, 0.0);

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;

            goal_selector.add_goal(4, Box::new(LongDistancePatrolGoal::new(0.7, 0.595)));
            goal_selector.add_goal(1, Box::new(ObtainRaidLeaderBannerGoal));
            goal_selector.add_goal(3, Box::new(PathfindToRaidGoal::default()));
            goal_selector.add_goal(4, Box::new(RaiderMoveThroughVillageGoal::new(1.05)));
            goal_selector.add_goal(5, Box::new(RaiderCelebrationGoal));

            goal_selector.add_goal(0, Box::new(SwimGoal::default()));
            goal_selector.add_goal(4, Box::new(MeleeAttackGoal::new(1.0, true)));
            goal_selector.add_goal(5, Box::new(WanderAroundGoal::water_avoiding(0.4)));
            goal_selector.add_goal(
                6,
                LookAtEntityGoal::with_default(mob_weak.clone(), &EntityType::PLAYER, 6.0),
            );
            goal_selector.add_goal(
                10,
                Box::new(LookAtEntityGoal::matching(
                    mob_weak,
                    TargetMatch::Mob,
                    8.0,
                    0.02,
                    false,
                )),
            );

            let target_selector = &mob_arc.mob_entity.target_selector;
            target_selector.add_goal(2, raider::revenge_goal());
            hunting::apply(target_selector, &mob_arc.mob_entity, RAVAGER_HUNTS);
        };

        mob_arc
    }

    fn strong_knockback(&self, target: &dyn EntityBase) {
        let self_pos = self.get_entity().pos.load();
        let target_entity = target.get_entity();
        let target_pos = target_entity.pos.load();
        let dx = target_pos.x - self_pos.x;
        let dz = target_pos.z - self_pos.z;
        let dist_sq = (dx * dx + dz * dz).max(0.001);
        target_entity.push_by(Vector3::new(dx / dist_sq * 4.0, 0.2, dz / dist_sq * 4.0));
    }

    fn roar(&self) {
        if !self.mob_entity.living_entity.is_alive() {
            return;
        }
        let entity = self.get_entity();
        let world = entity.world.load();
        let mob_griefing = world.level_info.load().game_rules.mob_griefing;
        let bb = entity.bounding_box.load().expand_all(4.0);

        for cand in world.get_all_at_box(&bb) {
            let cand_entity = cand.get_entity();
            if *cand_entity.entity_type == EntityType::RAVAGER
                || !cand.get_living_entity().is_some_and(LivingEntity::is_alive)
            {
                continue;
            }
            if !mob_griefing && *cand_entity.entity_type == EntityType::ARMOR_STAND {
                continue;
            }
            if !cand_entity
                .entity_type
                .has_tag(&tag::EntityType::MINECRAFT_ILLAGER)
            {
                cand.damage_with_context(
                    cand.as_ref(),
                    ROAR_DAMAGE,
                    DamageType::MOB_ATTACK,
                    Some(entity.pos.load()),
                    Some(self),
                    Some(self),
                );
            }
            if cand.get_player().is_none() {
                self.strong_knockback(cand.as_ref());
            }
        }

        world.emit_game_event_with_context(
            GameEvent::EntityAction.name(),
            entity.pos.load(),
            &GameEventContext {
                source_entity: Some(self),
            },
        );
        world.send_entity_status(entity, EntityStatus::RavagerRoared, ActorEventID::None);
    }
}

impl Mob for RavagerEntity {
    fn check_spawn_obstruction(&self, level: &dyn SpawnRuleLevel) -> bool {
        !level.contains_any_liquid(self.get_entity().bounding_box.load())
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        Some(Sound::EntityRavagerAmbient)
    }

    fn get_max_head_rotation(&self) -> f32 {
        45.0
    }

    fn update_control_flags(&self) {
        let no_non_raider_controller = self.get_controlling_passenger().is_none_or(|passenger| {
            passenger.get_mob().is_none()
                || passenger
                    .get_entity()
                    .entity_type
                    .has_tag(&tag::EntityType::MINECRAFT_RAIDERS)
        });
        let not_in_boat = self
            .get_entity()
            .get_vehicle()
            .is_none_or(|vehicle| !(vehicle.as_ref() as &dyn std::any::Any).is::<BoatEntity>());
        let goals = &self.mob_entity.goals_selector;
        goals.set_control_enabled(Controls::MOVE, no_non_raider_controller);
        goals.set_control_enabled(Controls::JUMP, no_non_raider_controller && not_in_boat);
        goals.set_control_enabled(Controls::LOOK, no_non_raider_controller);
        goals.set_control_enabled(Controls::TARGET, no_non_raider_controller);
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityRavagerStep, 0.15, 1.0);
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn get_attack_bounding_box(&self, horizontal_expansion: f64) -> BoundingBox {
        super::attack_bounding_box(&self.mob_entity.living_entity.entity, horizontal_expansion)
            .expand(-0.05, 0.0, -0.05)
    }

    fn is_mob_immobile(&self) -> bool {
        self.mob_entity.living_entity.is_dead_or_dying()
            || self.attack_tick.load(Ordering::Relaxed) > 0
            || self.stunned_tick.load(Ordering::Relaxed) > 0
            || self.roar_tick.load(Ordering::Relaxed) > 0
    }

    fn has_line_of_sight(&self, target: &Entity) -> bool {
        if self.stunned_tick.load(Ordering::Relaxed) > 0
            || self.roar_tick.load(Ordering::Relaxed) > 0
        {
            return false;
        }
        self.mob_entity
            .sensing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .has_line_of_sight(self.get_entity(), target)
    }

    fn do_hurt_target(&self, target: &dyn EntityBase) -> bool {
        let entity = self.get_entity();
        self.attack_tick.store(ATTACK_DURATION, Ordering::Relaxed);
        entity.world.load().send_entity_status(
            entity,
            EntityStatus::StartAttacking,
            ActorEventID::StartAttacking,
        );
        self.play_entity_sound(Sound::EntityRavagerAttack, 1.0, 1.0);
        self.mob_entity.try_attack(self, target)
    }

    fn blocked_by_item(&self, defender: &dyn EntityBase) {
        if self.roar_tick.load(Ordering::Relaxed) > 0 {
            return;
        }
        if self.get_random().random::<f64>() < 0.5 {
            self.stunned_tick.store(STUNNED_DURATION, Ordering::Relaxed);
            self.play_entity_sound(Sound::EntityRavagerStunned, 1.0, 1.0);
            let entity = self.get_entity();
            entity.world.load().send_entity_status(
                entity,
                EntityStatus::RavagerStunned,
                ActorEventID::None,
            );
            defender.push(self);
        } else {
            self.strong_knockback(defender);
        }
        defender.get_entity().mark_hurt();
    }

    fn post_tick(&self) {
        let living = &self.mob_entity.living_entity;
        if !living.is_alive() {
            return;
        }

        let current_speed = living.get_attribute_base(&Attributes::MOVEMENT_SPEED);
        let target_speed = if self.is_mob_immobile() {
            0.0
        } else {
            let goal_speed = if self.mob_entity.get_target().is_some() {
                ATTACK_MOVEMENT_SPEED
            } else {
                BASE_MOVEMENT_SPEED
            };
            current_speed + (goal_speed - current_speed) * 0.1
        };
        // A cancelled step leaves the speed as it was, so the same step comes up again until
        // the goal changes; it is asked for once. A step that changes nothing still counts, so
        // a later return to the cancelled step asks again.
        self.cancelled_speed.attempt(target_speed.to_bits(), || {
            target_speed == current_speed
                || living.set_attribute_base(
                    &Attributes::MOVEMENT_SPEED,
                    target_speed,
                    AttributeCause::Mob(AttributeMobCause::Behavior),
                )
        });

        let entity = &living.entity;
        let world = entity.world.load();
        if entity.horizontal_collision.load(Ordering::Relaxed)
            && world.level_info.load().game_rules.mob_griefing
        {
            let bb = entity.bounding_box.load().expand_all(0.2);
            let min = BlockPos::floored_v(bb.min);
            let max = BlockPos::floored_v(bb.max);
            let mut destroyed = false;
            if world.has_chunks_at(min.0.x, min.0.z, max.0.x, max.0.z) {
                for pos in BlockPos::iterate(min, max) {
                    let block = world.get_block(&pos);
                    if block.has_tag(&tag::Block::MINECRAFT_LEAVES)
                        && world
                            .break_block(&pos, None, BlockFlags::NOTIFY_ALL)
                            .is_some()
                    {
                        destroyed = true;
                    }
                }
            }
            if !destroyed && entity.on_ground.load(Ordering::Relaxed) {
                living.jump_from_ground(1.0);
            }
        }

        let prev_roar = self.roar_tick.load(Ordering::Relaxed);
        if prev_roar > 0 {
            let next_roar = prev_roar - 1;
            self.roar_tick.store(next_roar, Ordering::Relaxed);
            if next_roar == ROAR_EXECUTION_TICK {
                self.roar();
            }
        }

        let prev_attack = self.attack_tick.load(Ordering::Relaxed);
        if prev_attack > 0 {
            self.attack_tick.store(prev_attack - 1, Ordering::Relaxed);
        }

        let prev_stun = self.stunned_tick.load(Ordering::Relaxed);
        if prev_stun > 0 {
            let next_stun = prev_stun - 1;
            self.stunned_tick.store(next_stun, Ordering::Relaxed);
            if next_stun == 0 {
                self.play_entity_sound(Sound::EntityRavagerRoar, 1.0, 1.0);
                self.roar_tick.store(ROAR_DURATION, Ordering::Relaxed);
            }
        }
    }

    fn as_patrolling_monster(&self) -> Option<&dyn PatrollingMonster> {
        Some(self)
    }

    fn as_raider(&self) -> Option<&dyn Raider> {
        Some(self)
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_raider_nbt(nbt);
        nbt.put_int("AttackTick", self.attack_tick.load(Ordering::Relaxed));
        nbt.put_int("StunTick", self.stunned_tick.load(Ordering::Relaxed));
        nbt.put_int("RoarTick", self.roar_tick.load(Ordering::Relaxed));
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.read_raider_nbt(nbt);
        self.attack_tick.store(
            nbt.get_numeric_int("AttackTick").unwrap_or(0),
            Ordering::Relaxed,
        );
        self.stunned_tick.store(
            nbt.get_numeric_int("StunTick").unwrap_or(0),
            Ordering::Relaxed,
        );
        self.roar_tick.store(
            nbt.get_numeric_int("RoarTick").unwrap_or(0),
            Ordering::Relaxed,
        );
    }
}

impl PatrollingMonster for RavagerEntity {
    fn get_patrol_data(&self) -> &PatrolData {
        &self.raider_data.patrol_data
    }

    fn can_be_leader(&self) -> bool {
        false
    }
}

impl Raider for RavagerEntity {
    fn get_raider_data(&self) -> &RaiderData {
        &self.raider_data
    }

    fn get_celebrate_sound(&self) -> Sound {
        Sound::EntityRavagerCelebrate
    }
}
