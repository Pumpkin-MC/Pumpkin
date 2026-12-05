use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, Ordering},
};

use pumpkin_data::entity::EntityType;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::text::TextComponent;

use crate::entity::ai::behavior::fleeing::{self, Flee};
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::brain::BrainState;
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::living::LivingEntity;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        Controls, Goal, active_target::ActiveTargetGoal, look_around::RandomLookAroundGoal,
        look_at_entity::LookAtEntityGoal, melee_attack::MeleeAttackGoal, open_door::OpenDoorGoal,
        swim::SwimGoal, wander_around::WanderAroundGoal,
    },
    mob::{
        Mob, MobEntity,
        patrol::{PatrolData, PatrollingMonster},
        raider::{self, HoldGroundAttackGoal, Raider, RaiderData},
    },
};
use crate::world::World;

const VINDICATOR_FLEES: &[Flee] = &[raider::flee_creaking(1, 1.0, 1.2)];

const VINDICATOR_HUNTS: &[Hunt] = &[
    Hunt::new(2, TargetMatch::Type(&EntityType::PLAYER), true),
    Hunt::new(3, TargetMatch::VILLAGER_LIKE, true),
    Hunt::new(3, TargetMatch::Type(&EntityType::IRON_GOLEM), true),
];

pub struct VindicatorEntity {
    pub mob_entity: MobEntity,
    pub raider_data: RaiderData,
    is_johnny: AtomicBool,
}

impl VindicatorEntity {
    #[must_use]
    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_entity = MobEntity::new(entity);
        let vindicator = Self {
            mob_entity,
            raider_data: RaiderData::default(),
            is_johnny: AtomicBool::new(false),
        };
        let mob_arc = Arc::new(vindicator);
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;
            raider::register_goals(goal_selector);

            goal_selector.add_goal(0, Box::new(SwimGoal::default()));
            goal_selector.add_goal(1, Box::new(OpenDoorGoal::new(false)));
            fleeing::apply(goal_selector, VINDICATOR_FLEES);
            goal_selector.add_goal(2, Box::new(HoldGroundAttackGoal::new(10.0)));
            goal_selector.add_goal(3, Box::new(MeleeAttackGoal::new(1.0, true)));
            goal_selector.add_goal(5, Box::new(WanderAroundGoal::new(1.0)));
            goal_selector.add_goal(
                6,
                LookAtEntityGoal::with_default(mob_weak, &EntityType::PLAYER, 8.0),
            );
            goal_selector.add_goal(7, Box::new(RandomLookAroundGoal::default()));

            let target_selector = &mob_arc.mob_entity.target_selector;
            target_selector.add_goal(1, raider::revenge_goal());
            hunting::apply(target_selector, &mob_arc.mob_entity, VINDICATOR_HUNTS);
            target_selector.add_goal(4, Box::new(JohnnyAttackGoal::new(&mob_arc.mob_entity)));
        };

        mob_arc
    }
}

/// Vanilla `Vindicator.VindicatorJohnnyAttackGoal`: a vindicator named Johnny attacks anything.
struct JohnnyAttackGoal(ActiveTargetGoal);

impl JohnnyAttackGoal {
    fn new(mob: &MobEntity) -> Self {
        Self(ActiveTargetGoal::new(
            mob,
            TargetMatch::Any,
            0,
            true,
            true,
            Some(|target: &LivingEntity, _world: &World| {
                // The only vanilla `attackable()` override.
                target.entity.entity_type != &EntityType::ARMOR_STAND
            }),
        ))
    }
}

impl Goal for JohnnyAttackGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        mob.cast_any()
            .downcast_ref::<VindicatorEntity>()
            .is_some_and(|vindicator| vindicator.is_johnny.load(Ordering::Relaxed))
            && self.0.can_start(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.0.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.0.start(mob);
        mob.get_mob_entity()
            .living_entity
            .no_action_time
            .store(0, Ordering::Relaxed);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.0.stop(mob);
    }

    fn controls(&self) -> Controls {
        self.0.controls()
    }
}

impl Mob for VindicatorEntity {
    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn as_patrolling_monster(&self) -> Option<&dyn PatrollingMonster> {
        Some(self)
    }

    fn as_raider(&self) -> Option<&dyn Raider> {
        Some(self)
    }

    fn on_custom_name_set(&self, name: &TextComponent) {
        if !self.is_johnny.load(Ordering::Relaxed) && name.clone().get_text() == "Johnny" {
            self.is_johnny.store(true, Ordering::Relaxed);
        }
    }

    // Vanilla `AbstractIllager.canAttack`: baby villagers are left alone.
    fn can_attack(&self, target: &dyn EntityBase) -> bool {
        let is_baby_villager = TargetMatch::VILLAGER_LIKE.matches(target.get_entity().entity_type)
            && target
                .get_living_entity()
                .is_some_and(LivingEntity::is_baby);
        !is_baby_villager && self.can_attack_base(target)
    }

    // Vanilla `AbstractIllager.considersEntityAsAlly`.
    fn mob_considers_entity_as_ally(
        &self,
        other: &dyn EntityBase,
        _brain: Option<&BrainState>,
    ) -> Option<bool> {
        let illager_friend = other
            .get_entity()
            .entity_type
            .has_tag(&tag::EntityType::MINECRAFT_ILLAGER_FRIENDS)
            && self.get_team_name().is_none()
            && other.get_team_name().is_none();
        Some(self.is_on_same_team(other) || illager_friend)
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_raider_nbt(nbt);
        if self.is_johnny.load(Ordering::Relaxed) {
            nbt.put_bool("Johnny", true);
        }
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.read_raider_nbt(nbt);
        self.is_johnny
            .store(nbt.get_bool("Johnny").unwrap_or(false), Ordering::Relaxed);
    }
}

impl PatrollingMonster for VindicatorEntity {
    fn get_patrol_data(&self) -> &PatrolData {
        &self.raider_data.patrol_data
    }
}

impl Raider for VindicatorEntity {
    fn get_raider_data(&self) -> &RaiderData {
        &self.raider_data
    }

    fn get_celebrate_sound(&self) -> Sound {
        Sound::EntityVindicatorCelebrate
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{
        ai::test_support, mob::illusioner::IllusionerEntity, passive::cow::CowEntity,
    };
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
    use pumpkin_world::chunk::ChunkData;

    #[tokio::test]
    async fn johnny_uses_his_latched_name_and_spares_illager_friends() {
        let folder = tempfile::tempdir().unwrap();
        let world = test_support::world(&folder);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let pos = Vector3::new(1.5, 64.0, 1.5);
        let vindicator =
            VindicatorEntity::new(Entity::new(world.clone(), pos, &EntityType::VINDICATOR));
        let mob = vindicator.as_ref();
        let friend = IllusionerEntity::new(Entity::new(
            world.clone(),
            pos + Vector3::new(2.0, 0.0, 0.0),
            &EntityType::ILLUSIONER,
        ));
        world.add_entity_silent(friend.clone());
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            pos + Vector3::new(4.0, 0.0, 0.0),
            &EntityType::COW,
        ));
        let mut goal = JohnnyAttackGoal::new(&mob.mob_entity);
        mob.set_custom_name(TextComponent::text("johnny"));
        assert!(!mob.is_johnny.load(Ordering::Relaxed));
        mob.set_custom_name(TextComponent::text("Johnny"));
        mob.set_custom_name(TextComponent::text("renamed"));
        assert!(!goal.can_start(mob));
        world.add_entity_silent(cow.clone());
        assert!(goal.can_start(mob));
        goal.start(mob);
        assert_eq!(
            mob.mob_entity.get_target().unwrap().get_entity().entity_id,
            cow.get_entity().entity_id
        );

        let mut saved = NbtCompound::new();
        mob.mob_write_nbt(&mut saved);
        assert_eq!(saved.get_bool("Johnny"), Some(true));
        mob.mob_read_nbt(&NbtCompound::new());
        assert!(!goal.can_start(mob));
        mob.mob_read_nbt(&saved);
        assert!(goal.can_start(mob));
        world.level.shutdown().await;
    }
}
