use std::sync::{
    Arc, Weak,
    atomic::{AtomicI32, Ordering::Relaxed},
};

use pumpkin_data::BlockState;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::entity_status::EntityStatus;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::sound::Sound;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use rand::RngExt;

use crate::entity::ageable::AgeableMob;
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::living::LivingEntity;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        look_around::RandomLookAroundGoal, look_at_entity::LookAtEntityGoal,
        melee_attack::MeleeAttackGoal, swim::SwimGoal, wander_around::WanderAroundGoal,
    },
    mob::{
        Mob, MobEntity,
        patrol::{PatrolData, PatrollingMonster},
        raider::{self, HoldGroundAttackGoal, Raider, RaiderData},
    },
};
use crate::world::World;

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
    stun_tick: AtomicI32,
    roar_tick: AtomicI32,
}

impl RavagerEntity {
    #[must_use]
    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_entity = MobEntity::new(entity);
        let ravager = Self {
            mob_entity,
            raider_data: RaiderData::default(),
            attack_tick: AtomicI32::new(0),
            stun_tick: AtomicI32::new(0),
            roar_tick: AtomicI32::new(0),
        };
        let mob_arc = Arc::new(ravager);
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;
            raider::register_goals(goal_selector);

            goal_selector.add_goal(0, Box::new(SwimGoal::default()));
            goal_selector.add_goal(2, Box::new(HoldGroundAttackGoal::new(10.0)));
            goal_selector.add_goal(4, Box::new(MeleeAttackGoal::new(1.0, true)));
            goal_selector.add_goal(5, Box::new(WanderAroundGoal::new(1.0)));
            goal_selector.add_goal(
                6,
                LookAtEntityGoal::with_default(mob_weak, &EntityType::PLAYER, 8.0),
            );
            goal_selector.add_goal(7, Box::new(RandomLookAroundGoal::default()));

            let target_selector = &mob_arc.mob_entity.target_selector;
            target_selector.add_goal(2, raider::revenge_goal());
            hunting::apply(target_selector, &mob_arc.mob_entity, RAVAGER_HUNTS);
        };

        mob_arc
    }

    fn strong_knockback(&self, target: &Entity) {
        let delta = target.pos.load() - self.get_entity().pos.load();
        let distance_sq = (delta.x * delta.x + delta.z * delta.z).max(0.001);
        target.push_by(Vector3::new(
            delta.x / distance_sq * 4.0,
            0.2,
            delta.z / distance_sq * 4.0,
        ));
    }

    fn roar(&self) {
        let entity = self.get_entity();
        let world = entity.world.load();
        let griefing = world.level_info.load().game_rules.mob_griefing;
        let area = entity.bounding_box.load().expand(4.0, 4.0, 4.0);
        for target in world.get_all_at_box(&area) {
            let target_entity = target.get_entity();
            let ty = target_entity.entity_type;
            if ty == &EntityType::RAVAGER
                || (!griefing && ty == &EntityType::ARMOR_STAND)
                || !target
                    .get_living_entity()
                    .is_some_and(LivingEntity::is_alive)
            {
                continue;
            }
            if !TargetMatch::ILLAGER.matches(ty) {
                target.damage_with_context(
                    target.as_ref(),
                    6.0,
                    DamageType::MOB_ATTACK,
                    None,
                    Some(self),
                    Some(self),
                );
            }
            // Event 69 makes the local Java player apply its own strong knockback.
            if target.get_player().is_none() {
                self.strong_knockback(target_entity);
            }
        }
        entity.emit_own_game_event(self, GameEvent::EntityAction);
        world.send_entity_status(entity, EntityStatus::RavagerRoared, ActorEventID::None);
    }
}

impl Mob for RavagerEntity {
    fn check_spawn_obstruction(&self, world: &World) -> bool {
        !world.contains_any_liquid(self.get_entity().bounding_box.load())
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityRavagerStep, 0.15, 1.0);
    }

    fn do_hurt_target(&self, target: &dyn EntityBase) -> bool {
        self.attack_tick.store(10, Relaxed);
        let entity = self.get_entity();
        entity.world.load().send_entity_status(
            entity,
            EntityStatus::StartAttacking,
            ActorEventID::StartAttacking,
        );
        self.play_entity_sound(Sound::EntityRavagerAttack, 1.0, 1.0);
        self.mob_entity.try_attack(self, target)
    }

    fn on_blocked_by_item(&self, defender: &dyn EntityBase) -> bool {
        if self.roar_tick.load(Relaxed) == 0 {
            if self.get_random().random_bool(0.5) {
                self.stun_tick.store(40, Relaxed);
                self.play_entity_sound(Sound::EntityRavagerStunned, 1.0, 1.0);
                let entity = self.get_entity();
                entity.world.load().send_entity_status(
                    entity,
                    EntityStatus::RavagerStunned,
                    ActorEventID::None,
                );
                defender.push(self);
            } else {
                self.strong_knockback(defender.get_entity());
            }
            defender.get_entity().sync_velocity.store(true, Relaxed);
        }
        true
    }

    fn is_mob_immobile(&self) -> bool {
        self.mob_entity.living_entity.is_dead_or_dying()
            || self.attack_tick.load(Relaxed) > 0
            || self.stun_tick.load(Relaxed) > 0
            || self.roar_tick.load(Relaxed) > 0
    }

    fn has_line_of_sight(&self, target: &Entity) -> bool {
        self.stun_tick.load(Relaxed) <= 0
            && self.roar_tick.load(Relaxed) <= 0
            && self.mob_entity.has_line_of_sight(target)
    }

    fn mob_ai_step(&self) {
        let living = &self.mob_entity.living_entity;
        if !living.is_alive() {
            return;
        }
        let base_speed = living.get_attribute_base(&Attributes::MOVEMENT_SPEED);
        let speed = if self.is_mob_immobile() {
            0.0
        } else {
            let max_speed = if self.mob_entity.get_target().is_some() {
                0.35
            } else {
                0.3
            };
            base_speed + 0.1 * (max_speed - base_speed)
        };
        if speed.to_bits() != base_speed.to_bits() {
            living.set_attribute_base(&Attributes::MOVEMENT_SPEED, speed);
        }

        if self.roar_tick.load(Relaxed) > 0 && self.roar_tick.fetch_sub(1, Relaxed) == 11 {
            self.roar();
        }
        if self.attack_tick.load(Relaxed) > 0 {
            self.attack_tick.fetch_sub(1, Relaxed);
        }
        if self.stun_tick.load(Relaxed) > 0 && self.stun_tick.fetch_sub(1, Relaxed) == 1 {
            self.play_entity_sound(Sound::EntityRavagerRoar, 1.0, 1.0);
            self.roar_tick.store(20, Relaxed);
        }
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn get_attack_bounding_box(
        &self,
        horizontal_expansion: f64,
    ) -> pumpkin_util::math::boundingbox::BoundingBox {
        // Vanilla `Ravager.getAttackBoundingBox`
        super::attack_bounding_box(&self.mob_entity.living_entity.entity, horizontal_expansion)
            .expand(-0.05, 0.0, -0.05)
    }

    fn as_patrolling_monster(&self) -> Option<&dyn PatrollingMonster> {
        Some(self)
    }

    fn as_raider(&self) -> Option<&dyn Raider> {
        Some(self)
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_raider_nbt(nbt);
        nbt.put_int("AttackTick", self.attack_tick.load(Relaxed));
        nbt.put_int("StunTick", self.stun_tick.load(Relaxed));
        nbt.put_int("RoarTick", self.roar_tick.load(Relaxed));
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.read_raider_nbt(nbt);
        self.attack_tick
            .store(nbt.get_int("AttackTick").unwrap_or(0), Relaxed);
        self.stun_tick
            .store(nbt.get_int("StunTick").unwrap_or(0), Relaxed);
        self.roar_tick
            .store(nbt.get_int("RoarTick").unwrap_or(0), Relaxed);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{
        ai::test_support,
        mob::{illusioner::IllusionerEntity, witch::WitchEntity},
    };
    use pumpkin_data::{
        data_component_impl::EquipmentSlot, dimension::Dimension, item::Item, item_stack::ItemStack,
    };
    use pumpkin_util::{Hand, math::vector2::Vector2};
    use pumpkin_world::chunk::ChunkData;

    #[tokio::test]
    async fn shield_resolves_ravager_attack_and_stun_leads_to_one_roar()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let pos = Vector3::new(4.0, 64.0, 4.0);
        let ravager = RavagerEntity::new(Entity::new(world.clone(), pos, &EntityType::RAVAGER));
        let friend = IllusionerEntity::new(Entity::new(
            world.clone(),
            pos - Vector3::new(0.0, 0.0, 2.0),
            &EntityType::ILLUSIONER,
        ));
        let witch = WitchEntity::new(Entity::new(
            world.clone(),
            pos + Vector3::new(2.0, 0.0, 0.0),
            &EntityType::WITCH,
        ));
        let other = RavagerEntity::new(Entity::new(
            world.clone(),
            pos + Vector3::new(1.0, 0.0, 0.0),
            &EntityType::RAVAGER,
        ));
        for entity in [
            ravager.clone() as Arc<dyn EntityBase>,
            friend.clone(),
            witch.clone(),
            other.clone(),
        ] {
            world.add_entity_silent(entity);
        }
        let friend_living = &friend.mob_entity.living_entity;
        let friend_health = friend_living.health.load();
        let witch_living = &witch.mob_entity.living_entity;
        let witch_health = witch_living.health.load();
        let other_health = other.mob_entity.living_entity.health.load();
        let shield = ItemStack::new(1, &Item::SHIELD);
        let use_time = shield.get_max_use_time() - 5;
        friend
            .mob_entity
            .set_item_slot(&EquipmentSlot::OFF_HAND, shield.clone());
        friend_living.set_active_hand(Hand::Left, shield, use_time);
        assert!(!ravager.do_hurt_target(friend.as_ref()));
        assert_eq!(friend_health, friend_living.health.load());
        assert!(friend.get_entity().sync_velocity.load(Relaxed));
        assert_eq!(ravager.attack_tick.load(Relaxed), 10);
        if ravager.stun_tick.load(Relaxed) == 0 {
            assert_eq!(
                friend.get_entity().velocity.load(),
                Vector3::new(0.0, 0.2, -2.0)
            );
        } else {
            assert_eq!(ravager.stun_tick.load(Relaxed), 40);
        }
        friend_living.clear_active_hand();
        friend.get_entity().velocity.store(Vector3::default());

        // Follow a saved stun through the same AI step on either shield roll.
        let mut saved = NbtCompound::new();
        ravager.mob_write_nbt(&mut saved);
        assert_eq!(saved.get_int("AttackTick"), Some(10));
        saved.put_int("StunTick", 40);
        ravager.mob_read_nbt(&saved);
        for _ in 0..39 {
            ravager.mob_ai_step();
        }
        assert_eq!(ravager.stun_tick.load(Relaxed), 1);
        assert!(!ravager.has_line_of_sight(friend.get_entity()));
        assert_eq!(
            ravager
                .mob_entity
                .living_entity
                .get_attribute_base(&Attributes::MOVEMENT_SPEED),
            0.0
        );
        ravager.mob_ai_step();
        assert_eq!(ravager.roar_tick.load(Relaxed), 20);
        for _ in 0..9 {
            ravager.mob_ai_step();
        }
        assert_eq!(witch_living.health.load(), witch_health);
        assert_eq!(friend.get_entity().velocity.load(), Vector3::default());
        ravager.mob_ai_step();
        assert_eq!(witch_living.health.load(), witch_health - 6.0);
        assert_eq!(friend_living.health.load(), friend_health);
        assert_eq!(
            friend.get_entity().velocity.load(),
            Vector3::new(0.0, 0.2, -2.0)
        );
        assert_eq!(other.mob_entity.living_entity.health.load(), other_health);
        assert_eq!(other.get_entity().velocity.load(), Vector3::default());
        let pushed = witch.get_entity().velocity.load();
        assert!(pushed.x >= 2.0);
        for _ in 0..10 {
            ravager.mob_ai_step();
        }
        assert_eq!(witch.get_entity().velocity.load(), pushed);
        assert!(!ravager.is_mob_immobile());
        world.level.shutdown().await;
        Ok(())
    }
}
