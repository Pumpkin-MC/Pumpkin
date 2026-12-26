use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, Weak};

use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::enchantment_provider::EnchantmentProvider;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::Difficulty;
use pumpkin_util::text::TextComponent;
use rand::RngExt;

use crate::entity::ageable::AgeableMob;
use crate::entity::ai::behavior::fleeing::{self, Flee};
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::brain::BrainState;
use crate::entity::ai::goal::active_target::ActiveTargetGoal;
use crate::entity::ai::goal::break_door::BreakDoorGoal;
use crate::entity::ai::goal::{Controls, Goal, to_goal_ticks};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::living::LivingEntity;
use crate::entity::mob::spawn::{EntitySpawnReason, SpawnGroupData};
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        look_at_entity::LookAtEntityGoal, melee_attack::MeleeAttackGoal, open_door::OpenDoorGoal,
        swim::SwimGoal, wander_around::WanderAroundGoal,
    },
    mob::{
        Mob, MobEntity, equipment,
        patrol::{LongDistancePatrolGoal, PatrolData, PatrollingMonster},
        raider::{
            self, HoldGroundAttackGoal, ObtainRaidLeaderBannerGoal, PathfindToRaidGoal, Raider,
            RaiderCelebrationGoal, RaiderData, RaiderMoveThroughVillageGoal,
        },
    },
};
use crate::world::World;
use crate::world::raid::Raid;

const VINDICATOR_FLEES: &[Flee] = &[raider::flee_creaking(1, 1.0, 1.2)];

const VINDICATOR_HUNTS: &[Hunt] = &[
    Hunt::new(2, TargetMatch::Type(&EntityType::PLAYER), true),
    Hunt::new(3, TargetMatch::VILLAGER_LIKE, true),
    Hunt::new(3, TargetMatch::Type(&EntityType::IRON_GOLEM), true),
];

const TAG_JOHNNY: &str = "Johnny";
const JOHNNY_NAME: &str = "Johnny";
/// The door break time passed to `BreakDoorGoal`; the goal still takes at least 240 ticks.
const DOOR_BREAK_TIME: i32 = 6;
/// `nextInt(reducedTickDelay(10))` in `VindicatorBreakDoorGoal.canUse`.
const BREAK_DOOR_CHANCE: i32 = 10;
const WANDER_SPEED: f64 = 0.6;
const LOOK_AT_PLAYER_RANGE: f32 = 3.0;
const LOOK_AT_MOB_RANGE: f32 = 8.0;
/// `LookAtPlayerGoal`'s default probability, used for the `Mob` goal.
const LOOK_AT_MOB_CHANCE: f32 = 0.02;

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

            // Same insertion order as vanilla's registerGoals chain, since equal priorities do not
            // preempt each other: PatrollingMonster, Raider, then Vindicator.
            goal_selector.add_goal(4, Box::new(LongDistancePatrolGoal::new(0.7, 0.595)));
            goal_selector.add_goal(1, Box::new(ObtainRaidLeaderBannerGoal));
            goal_selector.add_goal(3, Box::new(PathfindToRaidGoal::default()));
            goal_selector.add_goal(4, Box::new(RaiderMoveThroughVillageGoal::new(1.05)));
            goal_selector.add_goal(5, Box::new(RaiderCelebrationGoal));
            goal_selector.add_goal(0, Box::new(SwimGoal::default()));
            fleeing::apply(goal_selector, VINDICATOR_FLEES);
            goal_selector.add_goal(2, Box::new(VindicatorBreakDoorGoal::new()));
            goal_selector.add_goal(3, Box::new(RaiderOpenDoorGoal(OpenDoorGoal::new(false))));
            goal_selector.add_goal(4, Box::new(HoldGroundAttackGoal::new(10.0)));
            goal_selector.add_goal(5, Box::new(MeleeAttackGoal::new(1.0, false)));
            goal_selector.add_goal(8, Box::new(WanderAroundGoal::new(WANDER_SPEED)));
            goal_selector.add_goal(
                9,
                Box::new(LookAtEntityGoal::new(
                    mob_weak.clone(),
                    &EntityType::PLAYER,
                    LOOK_AT_PLAYER_RANGE,
                    1.0,
                    false,
                )),
            );
            goal_selector.add_goal(
                10,
                Box::new(LookAtEntityGoal::matching(
                    mob_weak,
                    TargetMatch::Mob,
                    LOOK_AT_MOB_RANGE,
                    LOOK_AT_MOB_CHANCE,
                    false,
                )),
            );

            let target_selector = &mob_arc.mob_entity.target_selector;
            target_selector.add_goal(1, raider::revenge_goal());
            hunting::apply(target_selector, &mob_arc.mob_entity, VINDICATOR_HUNTS);
            target_selector.add_goal(4, Box::new(JohnnyAttackGoal::new(&mob_arc.mob_entity)));
        };

        mob_arc
    }

    fn is_johnny(&self) -> bool {
        self.is_johnny.load(Ordering::Relaxed)
    }
}

fn is_johnny(mob: &dyn Mob) -> bool {
    mob.cast_any()
        .downcast_ref::<VindicatorEntity>()
        .is_some_and(VindicatorEntity::is_johnny)
}

fn has_active_raid(mob: &dyn Mob) -> bool {
    mob.as_raider().is_some_and(Raider::has_active_raid)
}

fn reset_no_action_time(mob: &dyn Mob) {
    mob.get_mob_entity()
        .living_entity
        .no_action_time
        .store(0, Ordering::Relaxed);
}

/// Vanilla `Vindicator.VindicatorBreakDoorGoal`: doors only break during a raid.
struct VindicatorBreakDoorGoal(BreakDoorGoal);

impl VindicatorBreakDoorGoal {
    fn new() -> Self {
        Self(BreakDoorGoal::with_door_break_time(
            DOOR_BREAK_TIME,
            Arc::new(|difficulty| matches!(difficulty, Difficulty::Normal | Difficulty::Hard)),
        ))
    }
}

impl Goal for VindicatorBreakDoorGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        has_active_raid(mob)
            && mob
                .get_random()
                .random_range(0..to_goal_ticks(BREAK_DOOR_CHANCE))
                == 0
            && self.0.can_start(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        has_active_raid(mob) && self.0.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.0.start(mob);
        reset_no_action_time(mob);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.0.stop(mob);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.0.tick(mob);
    }

    fn should_run_every_tick(&self) -> bool {
        self.0.should_run_every_tick()
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }
}

/// Vanilla `AbstractIllager.RaiderOpenDoorGoal`: doors only open during a raid.
struct RaiderOpenDoorGoal(OpenDoorGoal);

impl Goal for RaiderOpenDoorGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        self.0.can_start(mob) && has_active_raid(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.0.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.0.start(mob);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.0.stop(mob);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.0.tick(mob);
    }

    fn should_run_every_tick(&self) -> bool {
        self.0.should_run_every_tick()
    }

    fn controls(&self) -> Controls {
        self.0.controls()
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
                // ArmorStand overrides LivingEntity.attackable() to false even though EntityType.attackable is true.
                target.entity.entity_type != &EntityType::ARMOR_STAND
                    && target.entity.entity_type.attackable.unwrap_or(true)
            }),
        ))
    }
}

impl Goal for JohnnyAttackGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        is_johnny(mob) && self.0.can_start(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.0.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.0.start(mob);
        reset_no_action_time(mob);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.0.stop(mob);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.0.tick(mob);
    }

    fn should_run_every_tick(&self) -> bool {
        self.0.should_run_every_tick()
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

    fn get_ambient_sound(&self) -> Option<Sound> {
        self.get_entity().entity_type.ambient_sound
    }

    // Vanilla `Vindicator.customServerAiStep`: only doors inside a raid can be opened.
    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        let steered = self.mob_entity.steered();
        if !steered.navigator().can_navigate_ground() {
            return;
        }
        let entity = self.get_entity();
        let raided = entity
            .world
            .load()
            .raids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_raid_at(&entity.block_pos.load())
            .is_some();
        steered.navigator().set_can_open_doors(raided);
    }

    // Vanilla `AbstractIllager.canAttack`: baby villagers are left alone.
    fn can_attack(&self, target: &dyn EntityBase) -> bool {
        let is_baby_villager = TargetMatch::VILLAGER_LIKE.matches(target.get_entity().entity_type)
            && target
                .get_mob()
                .and_then(Mob::as_ageable)
                .is_some_and(AgeableMob::is_baby);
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
        if self.is_johnny() {
            nbt.put_bool(TAG_JOHNNY, true);
        }
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.read_raider_nbt(nbt);
        // The name is already loaded here, and as in vanilla the saved flag overrides it.
        self.is_johnny
            .store(nbt.get_bool(TAG_JOHNNY).unwrap_or(false), Ordering::Relaxed);
    }

    fn on_custom_name_changed(&self, name: &TextComponent) {
        if name.clone().get_text() == JOHNNY_NAME {
            self.is_johnny.store(true, Ordering::Relaxed);
        }
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        self.set_can_join_raid(true);
        self.finalize_patrol_spawn(reason);
        self.mob_entity
            .steered()
            .navigator()
            .set_can_open_doors(true);
        let difficulty = equipment::RegionalDifficulty::at(world, self.get_entity().pos.load());
        self.populate_default_equipment_slots(world, &difficulty);
        self.populate_default_equipment_enchantments(&difficulty);
        self.default_finalize_spawn(world, group_data)
    }

    fn populate_default_equipment_slots(
        &self,
        _world: &Arc<World>,
        _difficulty: &equipment::RegionalDifficulty,
    ) {
        if self.raider_data.raid_id.load().is_none() {
            self.mob_entity.set_item_slot(
                &EquipmentSlot::MAIN_HAND,
                ItemStack::new(1, &Item::IRON_AXE),
            );
        }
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

    fn apply_raid_buffs(&self, raid: &Raid, wave: i32, _is_captain: bool) {
        let mut axe = ItemStack::new(1, &Item::IRON_AXE);
        if self.get_random().random::<f32>() <= raid.get_enchant_odds() {
            let provider = if wave > Raid::get_num_groups(Difficulty::Normal) {
                &EnchantmentProvider::RAID_VINDICATOR_POST_WAVE_5
            } else {
                &EnchantmentProvider::RAID_VINDICATOR
            };
            let world = self.get_entity().world.load_full();
            let regional = equipment::RegionalDifficulty::at(&world, self.get_entity().pos.load());
            provider.apply_to_stack(&mut axe, regional.special_multiplier);
        }
        self.mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, axe);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::world;
    use pumpkin_util::math::vector3::Vector3;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn vindicator(world: &Arc<World>) -> Arc<VindicatorEntity> {
        VindicatorEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::VINDICATOR,
        ))
    }

    #[tokio::test]
    async fn johnny_sticks_after_the_name_changes_and_is_saved() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let named = vindicator(&world);

        let rename = |vindicator: &VindicatorEntity, name: &str| {
            EntityBase::set_custom_name(vindicator, TextComponent::text(name.to_owned()));
        };

        rename(&named, "Bob");
        assert!(!named.is_johnny());
        rename(&named, JOHNNY_NAME);
        assert!(named.is_johnny());
        rename(&named, "Bob");
        assert!(named.is_johnny());

        let mut saved = NbtCompound::new();
        named.mob_write_nbt(&mut saved);
        let loaded = vindicator(&world);
        loaded.mob_read_nbt(&saved);
        assert!(loaded.is_johnny());

        // A name loaded from NBT does not count without the saved flag.
        let from_nbt = vindicator(&world);
        from_nbt
            .get_entity()
            .set_custom_name(TextComponent::text(JOHNNY_NAME));
        from_nbt.mob_read_nbt(&NbtCompound::new());
        assert!(!from_nbt.is_johnny());
        rename(&from_nbt, JOHNNY_NAME);
        assert!(from_nbt.is_johnny());

        let mut calm = NbtCompound::new();
        vindicator(&world).mob_write_nbt(&mut calm);
        assert!(calm.get_bool(TAG_JOHNNY).is_none());
        world.level.shutdown().await;
        Ok(())
    }
}
