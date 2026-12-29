use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, Ordering},
};

use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::enchantment_provider::EnchantmentProvider;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::Difficulty;
use rand::RngExt;

use crate::entity::ai::behavior::fleeing::{self, Flee};
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::brain::BrainState;
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::mob::spawn::{EntitySpawnReason, SpawnGroupData, SpawnRuleLevel};
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        look_at_entity::LookAtEntityGoal, ranged_crossbow_attack::RangedCrossbowAttackGoal,
        swim::SwimGoal, wander_around::WanderAroundGoal,
    },
    living::LivingEntity,
    mob::{
        Mob, MobEntity,
        crossbow_attack_mob::CrossbowAttackMob,
        equipment,
        patrol::{LongDistancePatrolGoal, PatrolData, PatrollingMonster},
        raider::{
            self, HoldGroundAttackGoal, ObtainRaidLeaderBannerGoal, PathfindToRaidGoal, Raider,
            RaiderCelebrationGoal, RaiderData, RaiderMoveThroughVillageGoal,
        },
    },
};
use crate::world::World;
use crate::world::raid::Raid;

const PILLAGER_FLEES: &[Flee] = &[raider::flee_creaking(1, 1.0, 1.2)];

const PILLAGER_HUNTS: &[Hunt] = &[
    Hunt::new(2, TargetMatch::Type(&EntityType::PLAYER), true),
    Hunt::new(3, TargetMatch::VILLAGER_LIKE, false),
    Hunt::new(3, TargetMatch::Type(&EntityType::IRON_GOLEM), true),
];

pub struct PillagerEntity {
    pub mob_entity: MobEntity,
    pub raider_data: RaiderData,
    pub is_charging_crossbow: AtomicBool,
    pub inventory: Mutex<[ItemStack; Self::INVENTORY_SIZE]>,
}

impl PillagerEntity {
    pub const INVENTORY_SIZE: usize = 5;
    pub const INVENTORY_SLOT_OFFSET: usize = 300;

    #[must_use]
    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_arc = Arc::new(Self {
            mob_entity: MobEntity::new(entity),
            raider_data: RaiderData::default(),
            is_charging_crossbow: AtomicBool::new(false),
            inventory: Mutex::new(std::array::from_fn(|_| ItemStack::EMPTY.clone())),
        });
        mob_arc.mob_entity.set_can_pick_up_loot(true);

        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;

            goal_selector.add_goal(0, Box::new(SwimGoal::default()));
            goal_selector.add_goal(1, Box::new(ObtainRaidLeaderBannerGoal));
            fleeing::apply(goal_selector, PILLAGER_FLEES);
            goal_selector.add_goal(2, Box::new(HoldGroundAttackGoal::new(10.0)));
            goal_selector.add_goal(3, Box::new(RangedCrossbowAttackGoal::new(1.0, 8.0)));
            goal_selector.add_goal(3, Box::new(PathfindToRaidGoal::default()));
            goal_selector.add_goal(4, Box::new(LongDistancePatrolGoal::new(0.7, 0.595)));
            goal_selector.add_goal(4, Box::new(RaiderMoveThroughVillageGoal::new(1.05)));
            goal_selector.add_goal(5, Box::new(RaiderCelebrationGoal));
            goal_selector.add_goal(8, Box::new(WanderAroundGoal::new(0.6)));
            goal_selector.add_goal(
                9,
                Box::new(LookAtEntityGoal::new(
                    mob_weak.clone(),
                    &EntityType::PLAYER,
                    15.0,
                    1.0,
                    false,
                )),
            );
            goal_selector.add_goal(
                10,
                Box::new(LookAtEntityGoal::matching(
                    mob_weak,
                    TargetMatch::Mob,
                    15.0,
                    0.02,
                    false,
                )),
            );

            let target_selector = &mob_arc.mob_entity.target_selector;
            target_selector.add_goal(1, raider::revenge_goal());
            hunting::apply(target_selector, &mob_arc.mob_entity, PILLAGER_HUNTS);
        };

        mob_arc
    }

    #[must_use]
    pub fn is_charging_crossbow(&self) -> bool {
        self.is_charging_crossbow.load(Ordering::Relaxed)
    }

    pub fn set_charging_crossbow(&self, is_charging: bool) {
        self.is_charging_crossbow
            .store(is_charging, Ordering::Relaxed);
        self.mob_entity
            .living_entity
            .entity
            .set_synced_data(tracked_data::pillager::IS_CHARGING_CROSSBOW, is_charging);
    }

    pub fn add_to_inventory(&self, mut item: ItemStack) -> Option<ItemStack> {
        if item.is_empty() {
            return None;
        }
        let mut inv = self
            .inventory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for slot in inv.iter_mut() {
            if !slot.is_empty() && slot.are_items_and_components_equal(&item) {
                let space = slot.get_max_stack_size().saturating_sub(slot.item_count);
                let transfer = space.min(item.item_count);
                slot.item_count += transfer;
                item.item_count -= transfer;
                if item.is_empty() {
                    return None;
                }
            }
        }
        for slot in inv.iter_mut() {
            if slot.is_empty() {
                let transfer = item.item_count.min(item.get_max_stack_size());
                let mut placed = item.clone();
                placed.item_count = transfer;
                *slot = placed;
                item.item_count -= transfer;
                if item.is_empty() {
                    return None;
                }
            }
        }
        Some(item)
    }

    pub fn drop_inventory(&self) {
        let items = {
            let mut inv = self
                .inventory
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::replace(&mut *inv, std::array::from_fn(|_| ItemStack::EMPTY.clone()))
        };
        let entity = &self.mob_entity.living_entity.entity;
        for item in items {
            if !item.is_empty() {
                entity.spawn_at_location(item);
            }
        }
    }
}

impl Mob for PillagerEntity {
    fn get_walk_target_value_in(
        &self,
        _pos: &pumpkin_util::math::position::BlockPos,
        _level: &dyn SpawnRuleLevel,
    ) -> f32 {
        0.0
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        let difficulty = equipment::RegionalDifficulty::at(world, self.get_entity().pos.load());
        self.populate_default_equipment_slots(world, &difficulty);
        self.populate_default_equipment_enchantments(&difficulty);
        self.set_can_join_raid(true);
        self.finalize_patrol_spawn(reason);
        self.default_finalize_spawn(world, group_data)
    }

    fn populate_default_equipment_slots(
        &self,
        _world: &Arc<World>,
        _difficulty: &equipment::RegionalDifficulty,
    ) {
        self.mob_entity.set_item_slot(
            &EquipmentSlot::MAIN_HAND,
            ItemStack::new(1, &Item::CROSSBOW),
        );
    }

    fn enchant_spawned_weapon(&self, difficulty: &equipment::RegionalDifficulty) {
        self.enchant_spawned_equipment(
            &EquipmentSlot::MAIN_HAND,
            MobEntity::MAX_ENCHANTED_WEAPON_CHANCE,
            difficulty,
        );
        if self.get_random().random_range(0..300) == 0 {
            let mut main_hand = self
                .mob_entity
                .living_entity
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&EquipmentSlot::MAIN_HAND);
            if main_hand.item == &Item::CROSSBOW {
                EnchantmentProvider::PILLAGER_SPAWN_CROSSBOW
                    .apply_to_stack(&mut main_hand, difficulty.special_multiplier);
                self.mob_entity
                    .set_item_slot(&EquipmentSlot::MAIN_HAND, main_hand);
            }
        }
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        Some(Sound::EntityPillagerAmbient)
    }

    fn can_attack(&self, target: &dyn EntityBase) -> bool {
        if TargetMatch::VILLAGER_LIKE.matches(target.get_entity().entity_type)
            && target
                .get_living_entity()
                .is_some_and(LivingEntity::is_baby)
        {
            return false;
        }
        self.can_attack_base(target)
    }

    fn mob_considers_entity_as_ally(
        &self,
        other: &dyn EntityBase,
        _brain: Option<&BrainState>,
    ) -> Option<bool> {
        (other
            .get_entity()
            .entity_type
            .has_tag(&tag::EntityType::MINECRAFT_ILLAGER_FRIENDS)
            && self.get_team_name().is_none()
            && other.get_team_name().is_none())
        .then_some(true)
    }

    fn pick_up_item(&self, item: &crate::entity::item::ItemEntity) {
        let stack = item
            .get_item_stack()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if stack.item.has_built_in_tag(&tag::Item::MINECRAFT_BANNERS) {
            if super::raider::try_pick_up_raid_banner(self, item) {
                return;
            }
            equipment::pick_up_item_as_equipment(self, item);
            return;
        }
        if self.has_active_raid() && stack.item == &Item::WHITE_BANNER {
            if let Some(remainder) = self.add_to_inventory(stack) {
                let mut guard = item
                    .get_item_stack()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.item_count = remainder.item_count;
            } else {
                item.get_entity().remove();
            }
        }
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn can_use_non_melee_weapon(&self, stack: &ItemStack) -> bool {
        stack.item == &Item::CROSSBOW
    }

    fn get_preferred_weapon_type(&self) -> Option<&'static tag::Tag> {
        Some(&tag::Item::MINECRAFT_PILLAGER_PREFERRED_WEAPONS)
    }

    fn set_inventory_slot(&self, slot: usize, mut stack: ItemStack) -> bool {
        let Some(index) = slot.checked_sub(Self::INVENTORY_SLOT_OFFSET) else {
            return false;
        };
        if !stack.is_empty() {
            stack.item_count = stack.item_count.min(stack.get_max_stack_size());
        }
        let mut inv = self
            .inventory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inv.get_mut(index).is_some_and(|slot_ref| {
            *slot_ref = stack;
            true
        })
    }

    fn as_patrolling_monster(&self) -> Option<&dyn PatrollingMonster> {
        Some(self)
    }

    fn as_raider(&self) -> Option<&dyn Raider> {
        Some(self)
    }

    fn as_crossbow_attack_mob(&self) -> Option<&dyn CrossbowAttackMob> {
        Some(self)
    }

    fn mob_init_data_tracker(&self) {
        self.set_charging_crossbow(self.is_charging_crossbow.load(Ordering::Relaxed));
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_raider_nbt(nbt);

        let inv = self
            .inventory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut items_tag = Vec::new();
        for item in inv.iter() {
            if !item.is_empty()
                && let Some(item_nbt) = item.to_nbt()
            {
                items_tag.push(NbtTag::Compound(item_nbt));
            }
        }
        if !items_tag.is_empty() {
            nbt.put_list("Inventory", items_tag);
        }
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.read_raider_nbt(nbt);

        if let Some(inv_list) = nbt.get_list("Inventory") {
            {
                let mut inv = self
                    .inventory
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for slot in inv.iter_mut() {
                    *slot = ItemStack::EMPTY.clone();
                }
            }
            for tag in inv_list.iter().take(64) {
                if let Some(compound) = tag.extract_compound()
                    && let Some(stack) = ItemStack::read_item_stack(compound)
                {
                    self.add_to_inventory(stack);
                }
            }
        }
        // Vanilla `Pillager.readAdditionalSaveData` always forces `setCanPickUpLoot(true)`.
        self.mob_entity.set_can_pick_up_loot(true);
    }

    fn on_damage(
        &self,
        _damage_type: pumpkin_data::damage::DamageType,
        _source: Option<&dyn EntityBase>,
    ) {
        if self.mob_entity.living_entity.dead.load(Ordering::Relaxed) {
            self.drop_inventory();
        }
    }
}

impl PatrollingMonster for PillagerEntity {
    fn get_patrol_data(&self) -> &PatrolData {
        &self.raider_data.patrol_data
    }
}

impl Raider for PillagerEntity {
    fn get_raider_data(&self) -> &RaiderData {
        &self.raider_data
    }

    fn get_celebrate_sound(&self) -> Sound {
        Sound::EntityPillagerCelebrate
    }

    fn apply_raid_buffs(&self, raid: &Raid, wave: i32, _is_captain: bool) {
        if self.get_random().random::<f32>() > raid.get_enchant_odds() {
            return;
        }
        let provider = if wave > Raid::get_num_groups(Difficulty::Normal) {
            &EnchantmentProvider::RAID_PILLAGER_POST_WAVE_5
        } else if wave > Raid::get_num_groups(Difficulty::Easy) {
            &EnchantmentProvider::RAID_PILLAGER_POST_WAVE_3
        } else {
            return;
        };
        let world = self.get_entity().world.load_full();
        let regional = equipment::RegionalDifficulty::at(&world, self.get_entity().pos.load());
        let mut crossbow = ItemStack::new(1, &Item::CROSSBOW);
        provider.apply_to_stack(&mut crossbow, regional.special_multiplier);
        self.mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, crossbow);
    }
}

impl CrossbowAttackMob for PillagerEntity {
    fn set_charging_crossbow(&self, is_charging: bool) {
        self.set_charging_crossbow(is_charging);
    }

    fn is_charging_crossbow(&self) -> bool {
        self.is_charging_crossbow()
    }

    fn on_crossbow_attack_performed(&self) {
        self.mob_entity
            .living_entity
            .no_action_time
            .store(0, Ordering::Relaxed);
    }
}
