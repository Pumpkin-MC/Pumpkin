use std::sync::Arc;

use pumpkin_data::attributes::Attributes;
use pumpkin_data::data_component_impl::{BlocksAttacksImpl, EquipmentSlot};
use pumpkin_data::entity::EntityType;
use pumpkin_data::environment_attribute::Activity;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::{RandomImpl, legacy_rand::LegacyRand};
use rand::RngExt;

use crate::entity::EntityBase;
use crate::entity::ai::brain::activity::ActivityData;
use crate::entity::ai::brain::behavior::{
    BehaviorControl, DoNothing, LookAtTargetSink, MoveToTargetSink, OneShot, Timed,
    back_up_if_too_close, copy_memory_with_expiry, crisis,
    crossbow_attack::CrossbowAttack,
    dismount_or_skip_mounting, door, erase_memory_if, go_to_target_location, go_to_wanted_item,
    interact::{interact_with, set_entity_look_target, set_look_and_interact},
    melee_attack, mount, one_shot, random_stroll, run_one, set_walk_target_from_look_target,
    spear_approach, spear_attack, spear_retreat, start_attacking, start_celebrating_if_target_dead,
    stop_attacking_if_target_invalid, stop_being_angry_if_target_dead, utils,
};
use crate::entity::ai::brain::memory::{MemoryModuleId, MemoryStatus, PackedMemories, types};
use crate::entity::ai::brain::sensing::{
    SensorType, is_entity_attackable, is_entity_attackable_ignoring_line_of_sight,
};
use crate::entity::ai::brain::{Brain, BrainProvider, BrainState, BrainTick, VisibilityContext};
use crate::entity::item::ItemEntity;
use crate::entity::living::LivingEntity;
use crate::entity::mob::Mob;
use crate::entity::mob::equipment as mob_equipment;
use crate::entity::mob::piglin::PiglinEntity;
use crate::entity::player::Player;
use crate::plugin::api::events::entity::entity_target::TargetReason;
use crate::plugin::api::events::entity::piglin_barter::PiglinBarterEvent;
use crate::world::World;

pub struct PiglinAi;

const MEMORY_TYPES: [MemoryModuleId; 37] = [
    types::UNIVERSAL_ANGER.id(),
    types::ATE_RECENTLY.id(),
    types::SPEAR_FLEEING_TIME.id(),
    types::SPEAR_FLEEING_POSITION.id(),
    types::SPEAR_CHARGE_POSITION.id(),
    types::SPEAR_ENGAGE_TIME.id(),
    types::SPEAR_STATUS.id(),
    types::LOOK_TARGET.id(),
    types::DOORS_TO_CLOSE.id(),
    types::NEAREST_LIVING_ENTITIES.id(),
    types::NEAREST_VISIBLE_LIVING_ENTITIES.id(),
    types::NEAREST_PLAYERS.id(),
    types::NEAREST_VISIBLE_PLAYER.id(),
    types::NEAREST_VISIBLE_ATTACKABLE_PLAYER.id(),
    types::NEAREST_VISIBLE_ATTACKABLE_PLAYERS.id(),
    types::NEAREST_VISIBLE_ADULT_PIGLINS.id(),
    types::NEARBY_ADULT_PIGLINS.id(),
    types::VISIBLE_ADULT_PIGLIN_COUNT.id(),
    types::VISIBLE_ADULT_HOGLIN_COUNT.id(),
    types::NEAREST_VISIBLE_WANTED_ITEM.id(),
    types::ITEM_PICKUP_COOLDOWN_TICKS.id(),
    types::HURT_BY.id(),
    types::HURT_BY_ENTITY.id(),
    types::WALK_TARGET.id(),
    types::CANT_REACH_WALK_TARGET_SINCE.id(),
    types::ATTACK_TARGET.id(),
    types::ATTACK_COOLING_DOWN.id(),
    types::INTERACTION_TARGET.id(),
    types::PATH.id(),
    types::ANGRY_AT.id(),
    types::AVOID_TARGET.id(),
    types::ADMIRING_ITEM.id(),
    types::TIME_TRYING_TO_REACH_ADMIRE_ITEM.id(),
    types::ADMIRING_DISABLED.id(),
    types::DISABLE_WALK_TO_ADMIRE_ITEM.id(),
    types::CELEBRATE_LOCATION.id(),
    types::DANCING.id(),
];

// Additional memories required explicitly outside behaviors/sensors above.
const EXTRA_MEMORY_TYPES: [MemoryModuleId; 7] = [
    types::HUNTED_RECENTLY.id(),
    types::NEAREST_VISIBLE_BABY_HOGLIN.id(),
    types::NEAREST_VISIBLE_NEMESIS.id(),
    types::NEAREST_VISIBLE_ZOMBIFIED.id(),
    types::RIDE_TARGET.id(),
    types::NEAREST_VISIBLE_HUNTABLE_HOGLIN.id(),
    types::NEAREST_REPELLENT.id(),
];

const SENSOR_TYPES: [SensorType; 5] = [
    SensorType::NearestLivingEntities,
    SensorType::NearestPlayers,
    SensorType::NearestItems,
    SensorType::HurtBy,
    SensorType::PiglinSpecific,
];

const ALL_MEMORY_TYPES: [MemoryModuleId; 44] = [
    MEMORY_TYPES[0],
    MEMORY_TYPES[1],
    MEMORY_TYPES[2],
    MEMORY_TYPES[3],
    MEMORY_TYPES[4],
    MEMORY_TYPES[5],
    MEMORY_TYPES[6],
    MEMORY_TYPES[7],
    MEMORY_TYPES[8],
    MEMORY_TYPES[9],
    MEMORY_TYPES[10],
    MEMORY_TYPES[11],
    MEMORY_TYPES[12],
    MEMORY_TYPES[13],
    MEMORY_TYPES[14],
    MEMORY_TYPES[15],
    MEMORY_TYPES[16],
    MEMORY_TYPES[17],
    MEMORY_TYPES[18],
    MEMORY_TYPES[19],
    MEMORY_TYPES[20],
    MEMORY_TYPES[21],
    MEMORY_TYPES[22],
    MEMORY_TYPES[23],
    MEMORY_TYPES[24],
    MEMORY_TYPES[25],
    MEMORY_TYPES[26],
    MEMORY_TYPES[27],
    MEMORY_TYPES[28],
    MEMORY_TYPES[29],
    MEMORY_TYPES[30],
    MEMORY_TYPES[31],
    MEMORY_TYPES[32],
    MEMORY_TYPES[33],
    MEMORY_TYPES[34],
    MEMORY_TYPES[35],
    MEMORY_TYPES[36],
    EXTRA_MEMORY_TYPES[0],
    EXTRA_MEMORY_TYPES[1],
    EXTRA_MEMORY_TYPES[2],
    EXTRA_MEMORY_TYPES[3],
    EXTRA_MEMORY_TYPES[4],
    EXTRA_MEMORY_TYPES[5],
    EXTRA_MEMORY_TYPES[6],
];

const ACTIVITY_PRIORITY: [Activity; 6] = [
    Activity::AdmireItem,
    Activity::Fight,
    Activity::Avoid,
    Activity::Celebrate,
    Activity::Ride,
    Activity::Idle,
];

const SAFE_ARMOR_SLOTS: [EquipmentSlot; 4] = [
    EquipmentSlot::HEAD,
    EquipmentSlot::CHEST,
    EquipmentSlot::LEGS,
    EquipmentSlot::FEET,
];

impl PiglinAi {
    pub const REPELLENT_DETECTION_RANGE_HORIZONTAL: i32 = 8;
    pub const REPELLENT_DETECTION_RANGE_VERTICAL: i32 = 4;
    pub const BARTERING_ITEM: &'static Item = &Item::GOLD_INGOT;
    pub const PLAYER_ANGER_RANGE: f64 = 16.0;
    pub const ANGER_DURATION: i32 = 600;
    pub const ADMIRE_DURATION: i32 = 119;
    pub const ADMIRING_DISABLED_DURATION: i32 = 400;
    pub const EAT_COOLDOWN: i32 = 200;
    pub const BABY_FLEE_DURATION_AFTER_GETTING_HIT: i32 = 100;
    pub const CELEBRATION_TIME: i32 = 300;
    pub const MIN_TIME_BETWEEN_HUNTS: i32 = 30 * 20;
    pub const MAX_TIME_BETWEEN_HUNTS: i32 = 120 * 20;
    pub const MAX_WALK_DISTANCE_TO_START_RIDING: i32 = 8;
    pub const RIDE_START_INTERVAL_MIN: i32 = 10 * 20;
    pub const RIDE_START_INTERVAL_MAX: i32 = 40 * 20;
    pub const RIDE_DURATION_MIN: i32 = 10 * 20;
    pub const RIDE_DURATION_MAX: i32 = 30 * 20;
    pub const RETREAT_DURATION_MIN: i32 = 5 * 20;
    pub const RETREAT_DURATION_MAX: i32 = 20 * 20;
    pub const MELEE_ATTACK_COOLDOWN: i32 = 20;
    pub const DESIRED_DISTANCE_FROM_ENTITY_WHEN_AVOIDING: i32 = 12;
    pub const MAX_LOOK_DIST: f32 = 8.0;
    pub const MAX_LOOK_DIST_FOR_PLAYER_HOLDING_LOVED_ITEM: f32 = 14.0;
    pub const INTERACTION_RANGE: i32 = 8;
    pub const MIN_DESIRED_DIST_FROM_TARGET_WHEN_HOLDING_CROSSBOW: i32 = 5;
    pub const SPEED_WHEN_STRAFING_BACK_FROM_TARGET: f32 = 0.75;
    pub const DESIRED_DISTANCE_FROM_ZOMBIFIED: f64 = 6.0;
    pub const AVOID_ZOMBIFIED_DURATION_MIN: i32 = 5 * 20;
    pub const AVOID_ZOMBIFIED_DURATION_MAX: i32 = 7 * 20;
    pub const BABY_AVOID_NEMESIS_DURATION_MIN: i32 = 5 * 20;
    pub const BABY_AVOID_NEMESIS_DURATION_MAX: i32 = 7 * 20;
    pub const PROBABILITY_OF_CELEBRATION_DANCE: f32 = 0.1;
    pub const SPEED_MULTIPLIER_WHEN_AVOIDING: f32 = 1.0;
    pub const SPEED_MULTIPLIER_WHEN_RETREATING: f32 = 1.0;
    pub const SPEED_MULTIPLIER_WHEN_MOUNTING: f32 = 0.8;
    pub const SPEED_MULTIPLIER_WHEN_GOING_TO_WANTED_ITEM: f32 = 1.0;
    pub const SPEED_MULTIPLIER_WHEN_GOING_TO_CELEBRATE_LOCATION: f32 = 1.0;
    pub const SPEED_MULTIPLIER_WHEN_DANCING: f32 = 0.6;
    pub const SPEED_MULTIPLIER_WHEN_IDLING: f32 = 0.6;
    pub const MAX_DISTANCE_TO_WALK_TO_ITEM: i32 = 9;
    pub const MAX_TIME_TO_WALK_TO_ITEM: i32 = 200;
    pub const HOW_LONG_TIME_TO_DISABLE_ADMIRE_WALKING_IF_CANT_REACH_ITEM: i32 = 200;
    pub const RANDOM_THROW_POS_RANGE_HORIZONTAL: i32 = 4;
    pub const RANDOM_THROW_POS_RANGE_VERTICAL: i32 = 2;

    #[must_use]
    pub fn make_brain(piglin: &PiglinEntity, packed: &PackedMemories) -> Brain {
        BrainProvider {
            memory_types: &ALL_MEMORY_TYPES,
            sensor_types: &SENSOR_TYPES,
            activities,
        }
        .make_brain(piglin, packed)
    }

    pub fn init_memories(piglin: &PiglinEntity, brain: &mut Brain) {
        let delay = piglin
            .get_random()
            .random_range(Self::MIN_TIME_BETWEEN_HUNTS..=Self::MAX_TIME_BETWEEN_HUNTS);
        brain.set_with_expiry(types::HUNTED_RECENTLY, true, i64::from(delay));
    }

    pub fn update_activity(piglin: &PiglinEntity) {
        let mut sound_to_play = None;
        let mut attacking = false;
        let mut should_stop_riding = false;
        let mut dancing = false;

        piglin.mob_entity.with_brain(piglin, |brain| {
            let old_activity = brain.get_active_non_core_activity();
            brain.set_active_activity_to_first_valid(&ACTIVITY_PRIORITY);
            let new_activity = brain.get_active_non_core_activity();

            if old_activity != new_activity {
                piglin
                    .previous_activity
                    .store(new_activity.unwrap_or(Activity::Idle));
                sound_to_play = new_activity
                    .map(|activity| Self::sound_for_activity_in_brain(piglin, brain, activity));
            }

            attacking = brain.has_memory_value(types::ATTACK_TARGET.id());
            should_stop_riding = !brain.has_memory_value(types::RIDE_TARGET.id())
                && Self::is_baby_riding_baby(piglin);

            if !brain.has_memory_value(types::CELEBRATE_LOCATION.id()) {
                brain.erase(types::DANCING.id());
            }
            dancing = brain.has_memory_value(types::DANCING.id());
        });

        if let Some(sound) = sound_to_play {
            <PiglinEntity as Mob>::make_sound(piglin, sound);
        }
        piglin.mob_entity.set_attacking(attacking);
        if should_stop_riding {
            piglin.get_entity().stop_riding();
        }
        piglin.set_dancing(dancing);
    }

    #[must_use]
    pub fn get_sound_for_current_activity(piglin: &PiglinEntity) -> Option<Sound> {
        let mut sound = None;
        piglin.mob_entity.with_brain(piglin, |brain| {
            sound = brain
                .get_active_non_core_activity()
                .map(|activity| Self::sound_for_activity_in_brain(piglin, brain, activity));
        });
        sound
    }

    fn sound_for_activity_in_brain(
        piglin: &PiglinEntity,
        brain: &BrainState,
        activity: Activity,
    ) -> Sound {
        if activity == Activity::Fight {
            return Sound::EntityPiglinAngry;
        }
        let world = piglin.mob_entity.living_entity.entity.world.load();
        if piglin.is_converting(&world) {
            return Sound::EntityPiglinRetreat;
        }
        if activity == Activity::Avoid && Self::is_near_avoid_target(piglin, brain) {
            return Sound::EntityPiglinRetreat;
        }
        if activity == Activity::AdmireItem {
            return Sound::EntityPiglinAdmiringItem;
        }
        if activity == Activity::Celebrate {
            return Sound::EntityPiglinCelebrate;
        }
        if Self::sees_player_holding_loved_item(brain) {
            return Sound::EntityPiglinJealous;
        }
        if Self::is_near_repellent(brain) {
            return Sound::EntityPiglinRetreat;
        }
        Sound::EntityPiglinAmbient
    }

    fn is_near_avoid_target(piglin: &PiglinEntity, brain: &BrainState) -> bool {
        let Some(target) = brain.get(types::AVOID_TARGET) else {
            return false;
        };
        let dist_limit = f64::from(Self::DESIRED_DISTANCE_FROM_ENTITY_WHEN_AVOIDING);
        target
            .get_entity()
            .pos
            .load()
            .squared_distance_to_vec(&piglin.get_entity().pos.load())
            < dist_limit * dist_limit
    }

    #[must_use]
    pub const fn is_barter_currency(item_stack: &ItemStack) -> bool {
        item_stack.item.id == Self::BARTERING_ITEM.id
    }

    #[must_use]
    pub fn is_loved_item(item_stack: &ItemStack) -> bool {
        item_stack.item.has_tag(&tag::Item::MINECRAFT_PIGLIN_LOVED)
    }

    #[must_use]
    pub fn is_food(item_stack: &ItemStack) -> bool {
        item_stack.item.has_tag(&tag::Item::MINECRAFT_PIGLIN_FOOD)
    }

    #[must_use]
    pub const fn is_zombified(entity_type: &EntityType) -> bool {
        entity_type.id == EntityType::ZOMBIFIED_PIGLIN.id || entity_type.id == EntityType::ZOGLIN.id
    }

    #[must_use]
    pub fn wants_to_dance(game_time: i64, killed_target_type: &EntityType) -> bool {
        if killed_target_type.id != EntityType::HOGLIN.id {
            return false;
        }
        LegacyRand::from_seed(game_time as u64).next_f32() < Self::PROBABILITY_OF_CELEBRATION_DANCE
    }

    #[must_use]
    pub fn is_wearing_safe_armor(entity: &LivingEntity) -> bool {
        let guard = entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for slot in &SAFE_ARMOR_SLOTS {
            if let Some(stack) = guard.equipment.get(slot)
                && !stack.is_empty()
                && stack.item.has_tag(&tag::Item::MINECRAFT_PIGLIN_SAFE_ARMOR)
            {
                return true;
            }
        }
        false
    }

    #[must_use]
    pub fn is_player_holding_loved_item(player: &Player) -> bool {
        let inventory = player.inventory();
        Self::is_loved_item(&inventory.held_item())
            || Self::is_loved_item(&inventory.off_hand_item())
    }

    fn is_entity_player_holding_loved_item(entity: &Arc<dyn EntityBase>) -> bool {
        let Some(living) = entity.get_living_entity() else {
            return false;
        };
        entity.get_entity().entity_type == &EntityType::PLAYER
            && (Self::is_loved_item(&living.held_item(entity.as_ref()))
                || Self::is_loved_item(&living.off_hand_item(entity.as_ref())))
    }

    #[must_use]
    pub fn is_idle(piglin: &dyn Mob) -> bool {
        piglin
            .get_mob_entity()
            .with_brain(piglin, |brain| brain.is_active(Activity::Idle))
    }

    fn has_memory(piglin: &PiglinEntity, brain: Option<&BrainState>, id: MemoryModuleId) -> bool {
        brain.map_or_else(
            || piglin.mob_entity.brain_has_memory_value(id),
            |state| state.has_memory_value(id),
        )
    }

    #[must_use]
    pub fn is_admiring_disabled(piglin: &PiglinEntity) -> bool {
        Self::has_memory(piglin, None, types::ADMIRING_DISABLED.id())
    }

    #[must_use]
    pub fn is_admiring_item(piglin: &PiglinEntity) -> bool {
        piglin
            .mob_entity
            .brain_has_memory_value(types::ADMIRING_ITEM.id())
    }

    #[must_use]
    pub fn can_admire(piglin: &PiglinEntity, item_stack: &ItemStack) -> bool {
        !Self::is_admiring_disabled(piglin)
            && !Self::is_admiring_item(piglin)
            && piglin.is_adult()
            && Self::is_barter_currency(item_stack)
    }

    #[must_use]
    pub fn is_not_holding_loved_item_in_off_hand(mob: &dyn Mob) -> bool {
        let off_hand = mob.get_mob_entity().living_entity.off_hand_item(mob);
        off_hand.is_empty() || !Self::is_loved_item(&off_hand)
    }

    #[must_use]
    pub fn wants_to_pickup(piglin: &PiglinEntity, item_stack: &ItemStack) -> bool {
        Self::wants_to_pickup_with_brain(piglin, item_stack, None)
    }

    #[must_use]
    pub fn wants_to_pickup_with_brain(
        piglin: &PiglinEntity,
        item_stack: &ItemStack,
        brain: Option<&BrainState>,
    ) -> bool {
        if piglin.is_baby()
            && item_stack
                .item
                .has_tag(&tag::Item::MINECRAFT_IGNORED_BY_PIGLIN_BABIES)
        {
            return false;
        }
        if item_stack
            .item
            .has_tag(&tag::Item::MINECRAFT_PIGLIN_REPELLENTS)
        {
            return false;
        }
        let has_attack_target = Self::has_memory(piglin, brain, types::ATTACK_TARGET.id());
        if Self::has_memory(piglin, brain, types::ADMIRING_DISABLED.id()) && has_attack_target {
            return false;
        }
        if Self::is_barter_currency(item_stack) {
            return Self::is_not_holding_loved_item_in_off_hand(piglin);
        }

        let has_space = piglin.can_add_to_inventory(item_stack);
        if item_stack.item.id == Item::GOLD_NUGGET.id {
            return has_space;
        }
        if Self::is_food(item_stack) {
            let ate_recently = Self::has_memory(piglin, brain, types::ATE_RECENTLY.id());
            return !ate_recently && has_space;
        }
        if Self::is_loved_item(item_stack) {
            return Self::is_not_holding_loved_item_in_off_hand(piglin) && has_space;
        }
        piglin.can_replace_current_item_for(item_stack)
    }

    pub fn pick_up_item(piglin: &PiglinEntity, item: &ItemEntity) {
        Self::stop_walking(piglin);

        let planned = {
            let stack = item
                .get_item_stack()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if stack.item.id == Item::GOLD_NUGGET.id {
                stack.item_count
            } else {
                stack.item_count.min(1)
            }
        };
        let Some(taken) = piglin
            .mob_entity
            .living_entity
            .pick_up_from(item, planned, |ground| ground.split(planned))
        else {
            return;
        };

        if Self::is_loved_item(&taken) {
            piglin.mob_entity.with_brain(piglin, |brain| {
                brain.erase(types::TIME_TRYING_TO_REACH_ADMIRE_ITEM.id());
            });
            Self::hold_in_off_hand(piglin, taken);
            Self::admire_gold_item(piglin);
            return;
        }

        let ate_recently = piglin
            .mob_entity
            .brain_has_memory_value(types::ATE_RECENTLY.id());
        if Self::is_food(&taken) && !ate_recently {
            Self::eat(piglin);
            return;
        }

        if mob_equipment::equip_item_if_possible(piglin, taken.clone()).is_empty() {
            Self::put_in_inventory(piglin, taken);
        }
    }

    pub fn mob_interact(
        piglin: &PiglinEntity,
        player: &Arc<Player>,
        item_stack: &mut ItemStack,
    ) -> bool {
        if Self::can_admire(piglin, item_stack) {
            let offered = item_stack.clone();
            let taken = item_stack.split_unless_creative(player.gamemode.load(), 1);
            Self::hold_in_off_hand(piglin, taken);
            Self::admire_gold_item(piglin);
            Self::stop_walking(piglin);
            player.trigger_entity_item_event(
                "minecraft:player_interacted_with_entity",
                piglin,
                &offered,
            );
            return true;
        }
        false
    }

    pub fn hold_in_off_hand(piglin: &PiglinEntity, item: ItemStack) {
        let current_offhand = piglin.off_hand_item();
        if !current_offhand.is_empty() {
            piglin
                .mob_entity
                .living_entity
                .entity
                .spawn_at_location(current_offhand);
        }
        piglin.hold_in_off_hand(item);
    }

    pub fn admire_gold_item(piglin: &PiglinEntity) {
        piglin.mob_entity.with_brain(piglin, |brain| {
            brain.set_with_expiry(types::ADMIRING_ITEM, true, i64::from(Self::ADMIRE_DURATION));
        });
    }

    pub fn cancel_admiring(piglin: &PiglinEntity) {
        let offhand = piglin.off_hand_item();
        if Self::is_admiring_item(piglin) && !offhand.is_empty() {
            piglin
                .mob_entity
                .living_entity
                .entity
                .spawn_at_location(offhand);
            piglin
                .mob_entity
                .set_item_slot(&EquipmentSlot::OFF_HAND, ItemStack::EMPTY.clone());
        }
    }

    pub fn stop_holding_off_hand_item(piglin: &PiglinEntity, bartering_enabled: bool) {
        let item = piglin
            .mob_entity
            .set_item_slot(&EquipmentSlot::OFF_HAND, ItemStack::EMPTY.clone());
        if item.is_empty() {
            return;
        }

        if piglin.is_adult() {
            let is_barter = Self::is_barter_currency(&item);
            if bartering_enabled && is_barter {
                let outcomes = Self::get_barter_response_items(piglin);
                let entity = &piglin.mob_entity.living_entity.entity;

                let mut event = PiglinBarterEvent::new(entity.entity_id, item, outcomes);
                if let Some(server) = entity.world.load().server.upgrade() {
                    event = server.plugin_manager.fire_blocking(&server, event);
                }

                if !event.cancelled {
                    Self::throw_items(piglin, event.outcome);
                }
            } else if !is_barter
                && mob_equipment::equip_item_if_possible(piglin, item.clone()).is_empty()
            {
                Self::put_in_inventory(piglin, item);
            }
        } else if mob_equipment::equip_item_if_possible(piglin, item.clone()).is_empty() {
            let main_hand = piglin.main_hand_item();
            if Self::is_loved_item(&main_hand) {
                Self::put_in_inventory(piglin, main_hand);
            } else {
                Self::throw_items(piglin, vec![main_hand]);
            }
            piglin.hold_in_main_hand(item);
        }
    }

    fn put_in_inventory(piglin: &PiglinEntity, item: ItemStack) {
        let remainder = piglin.add_to_inventory(item);
        Self::throw_items_toward_random_pos(piglin, vec![remainder]);
    }

    #[must_use]
    pub fn get_barter_response_items(piglin: &PiglinEntity) -> Vec<ItemStack> {
        let world = piglin.mob_entity.living_entity.entity.world.load();
        let Some(table) = world.get_loot_table("minecraft:gameplay/piglin_bartering") else {
            return Vec::new();
        };
        let params = crate::world::loot::LootContextParameters {
            world: Some(&world),
            this_entity: Some(piglin),
            ..Default::default()
        };
        crate::world::loot::generate_loot_from_handle(&table, rand::random(), &params)
    }

    pub fn throw_items(piglin: &PiglinEntity, items: Vec<ItemStack>) {
        let mut visible_player = None;
        piglin.mob_entity.with_brain(piglin, |brain| {
            visible_player = brain.get(types::NEAREST_VISIBLE_PLAYER).cloned();
        });
        match visible_player {
            Some(player) => {
                Self::throw_items_toward_pos(piglin, items, player.get_entity().pos.load());
            }
            None => Self::throw_items_toward_random_pos(piglin, items),
        }
    }

    pub fn throw_items_toward_random_pos(piglin: &PiglinEntity, items: Vec<ItemStack>) {
        Self::throw_items_toward_pos(piglin, items, Self::random_nearby_pos(piglin));
    }

    fn throw_items_toward_pos(piglin: &PiglinEntity, items: Vec<ItemStack>, target: Vector3<f64>) {
        // Vanilla checks the list, not the stacks, so an empty leftover from
        // `put_in_inventory` still swings the off hand.
        if items.is_empty() {
            return;
        }
        piglin.mob_entity.living_entity.swing_off_hand();
        let dest = Vector3::new(target.x, target.y + 1.0, target.z);
        for item in items {
            if !item.is_empty() {
                utils::throw_item(piglin, item, dest);
            }
        }
    }

    fn random_nearby_pos(piglin: &PiglinEntity) -> Vector3<f64> {
        crate::entity::ai::random_pos::land_random_pos(
            piglin,
            Self::RANDOM_THROW_POS_RANGE_HORIZONTAL,
            Self::RANDOM_THROW_POS_RANGE_VERTICAL,
        )
        .unwrap_or_else(|| piglin.mob_entity.living_entity.entity.pos.load())
    }

    fn stop_walking(piglin: &PiglinEntity) {
        piglin.mob_entity.with_brain(piglin, |brain| {
            brain.erase(types::WALK_TARGET.id());
        });
        piglin.mob_entity.steered().navigator().stop();
    }

    fn eat(piglin: &PiglinEntity) {
        piglin.mob_entity.with_brain(piglin, |brain| {
            brain.set_with_expiry(types::ATE_RECENTLY, true, i64::from(Self::EAT_COOLDOWN));
        });
    }

    pub fn on_guarded_block_broken(
        world: &Arc<World>,
        block: &pumpkin_data::Block,
        cause: Option<&Arc<Player>>,
    ) {
        if let Some(player) = cause
            && block.has_tag(&tag::Block::MINECRAFT_GUARDED_BY_PIGLINS)
        {
            Self::anger_nearby_piglins(world, player, false);
        }
    }

    /// Angers nearby idle piglins when a player opens/breaks guarded blocks or containers.
    pub fn anger_nearby_piglins(
        world: &Arc<World>,
        player: &Player,
        only_if_they_see_the_player: bool,
    ) {
        let search = player.get_entity().bounding_box.load().expand(
            Self::PLAYER_ANGER_RANGE,
            Self::PLAYER_ANGER_RANGE,
            Self::PLAYER_ANGER_RANGE,
        );
        let player_entity = world.get_player_by_id(player.entity_id());
        let Some(player_arc) = player_entity else {
            return;
        };
        let player_base: Arc<dyn EntityBase> = player_arc;

        let nearby = world.get_entities_at_box(&search);
        for candidate in nearby {
            let Some(mob) = candidate.get_mob() else {
                continue;
            };
            let Some(piglin) = mob.as_piglin() else {
                continue;
            };
            let mut should_anger = false;
            piglin.mob_entity.with_brain(piglin, |brain| {
                if brain.is_active(Activity::Idle)
                    && (!only_if_they_see_the_player
                        || brain
                            .get(types::NEAREST_VISIBLE_LIVING_ENTITIES)
                            .is_some_and(|visible| {
                                let ctx = Self::visibility_ctx(piglin, brain, world);
                                visible.contains(player_base.as_ref(), &ctx)
                            }))
                {
                    should_anger = true;
                }
            });
            if should_anger {
                let universal = world.level_info.load().game_rules.universal_anger;
                piglin.mob_entity.with_brain(piglin, |brain| {
                    if universal {
                        Self::set_anger_target_to_nearest_targetable_player_if_found(
                            piglin,
                            brain,
                            world,
                            player_base.as_ref(),
                        );
                    } else {
                        Self::set_anger_target(piglin, brain, world, player_base.as_ref());
                    }
                });
            }
        }
    }

    pub fn was_hurt_by(piglin: &PiglinEntity, attacker: &dyn EntityBase) {
        let attacker_entity = attacker.get_entity();
        if attacker_entity.entity_type == &EntityType::PIGLIN {
            return;
        }
        if !piglin.off_hand_item().is_empty() {
            Self::stop_holding_off_hand_item(piglin, false);
        }

        let world = piglin.mob_entity.living_entity.entity.world.load_full();
        let mut baby_broadcast = false;
        let mut hoglin_retreat = false;
        let mut adult_retaliate = false;
        let mut visible_adult_piglins = Vec::new();
        let mut nearby_adult_piglins = Vec::new();

        piglin.mob_entity.with_brain(piglin, |brain| {
            brain.erase(types::CELEBRATE_LOCATION.id());
            brain.erase(types::DANCING.id());
            brain.erase(types::ADMIRING_ITEM.id());

            if attacker_entity.entity_type == &EntityType::PLAYER {
                brain.set_with_expiry(
                    types::ADMIRING_DISABLED,
                    true,
                    i64::from(Self::ADMIRING_DISABLED_DURATION),
                );
            }

            if let Some(avoid) = brain.get(types::AVOID_TARGET)
                && avoid.get_entity().entity_type != attacker_entity.entity_type
            {
                brain.erase(types::AVOID_TARGET.id());
            }

            if let Some(visible) = brain.get(types::NEAREST_VISIBLE_ADULT_PIGLINS) {
                visible_adult_piglins.clone_from(visible);
            }
            if piglin.is_baby() {
                if let Some(nearby) = brain.get(types::NEARBY_ADULT_PIGLINS) {
                    nearby_adult_piglins.clone_from(nearby);
                }
                if let Some(attacker_arc) = Self::find_entity_arc(&world, attacker) {
                    brain.set_with_expiry(
                        types::AVOID_TARGET,
                        attacker_arc,
                        i64::from(Self::BABY_FLEE_DURATION_AFTER_GETTING_HIT),
                    );
                }
                let ctx = Self::visibility_ctx(piglin, brain, &world);
                if is_entity_attackable_ignoring_line_of_sight(&ctx, attacker) {
                    baby_broadcast = true;
                }
                return;
            }

            if attacker_entity.entity_type == &EntityType::HOGLIN
                && Self::hoglins_outnumber_piglins(brain)
            {
                if let Some(attacker_arc) = Self::find_entity_arc(&world, attacker) {
                    Self::set_avoid_target_and_dont_hunt_for_a_while(piglin, brain, attacker_arc);
                }
                hoglin_retreat = true;
                return;
            }

            adult_retaliate = true;
        });

        if baby_broadcast {
            Self::broadcast_anger_target(&world, attacker, &nearby_adult_piglins);
        } else if hoglin_retreat {
            if let Some(attacker_arc) = Self::find_entity_arc(&world, attacker) {
                Self::broadcast_retreat(&visible_adult_piglins, &attacker_arc);
            }
        } else if adult_retaliate {
            Self::maybe_retaliate(piglin, &world, attacker);
        }
    }

    pub(super) fn maybe_retaliate(piglin: &dyn Mob, world: &Arc<World>, attacker: &dyn EntityBase) {
        let result = piglin.get_mob_entity().with_brain(piglin, |brain| {
            if brain.is_active(Activity::Avoid)
                || !is_entity_attackable_ignoring_line_of_sight(
                    &Self::visibility_ctx(piglin, brain, world),
                    attacker,
                )
                || utils::is_other_target_much_further_away_than_current_attack_target(
                    brain, piglin, attacker, 4.0,
                )
            {
                return None;
            }

            let universal_anger = attacker.get_entity().entity_type == &EntityType::PLAYER
                && world.level_info.load().game_rules.universal_anger;
            if universal_anger {
                Self::set_anger_target_to_nearest_targetable_player_if_found(
                    piglin, brain, world, attacker,
                );
            } else {
                Self::set_anger_target(piglin, brain, world, attacker);
            }
            let nearby = brain.get(types::NEARBY_ADULT_PIGLINS)?.clone();
            Some((universal_anger, nearby))
        });

        let Some((universal_anger, nearby)) = result else {
            return;
        };
        if universal_anger {
            Self::broadcast_universal_anger(world, &nearby);
        } else {
            Self::broadcast_anger_target(world, attacker, &nearby);
        }
    }

    fn set_anger_target(
        piglin: &dyn Mob,
        brain: &mut BrainState,
        world: &Arc<World>,
        target: &dyn EntityBase,
    ) {
        let ctx = Self::visibility_ctx(piglin, brain, world);
        if !is_entity_attackable_ignoring_line_of_sight(&ctx, target) {
            return;
        }
        brain.erase(types::CANT_REACH_WALK_TARGET_SINCE.id());
        let target_entity = target.get_entity();
        brain.set_with_expiry(
            types::ANGRY_AT,
            target_entity.entity_uuid,
            i64::from(Self::ANGER_DURATION),
        );
        if target_entity.entity_type == &EntityType::HOGLIN
            && piglin.as_piglin().is_some_and(PiglinEntity::can_hunt)
        {
            Self::dont_kill_any_more_hoglins_for_a_while(piglin, brain);
        }
        if target_entity.entity_type == &EntityType::PLAYER
            && world.level_info.load().game_rules.universal_anger
        {
            brain.set_with_expiry(
                types::UNIVERSAL_ANGER,
                true,
                i64::from(Self::ANGER_DURATION),
            );
        }
    }

    fn set_anger_target_to_nearest_targetable_player_if_found(
        piglin: &dyn Mob,
        brain: &mut BrainState,
        world: &Arc<World>,
        fallback: &dyn EntityBase,
    ) {
        let nearest = brain.get(types::NEAREST_VISIBLE_ATTACKABLE_PLAYER).cloned();
        if let Some(player) = nearest {
            Self::set_anger_target(piglin, brain, world, player.as_ref());
        } else {
            Self::set_anger_target(piglin, brain, world, fallback);
        }
    }

    fn set_anger_target_if_closer_than_current(
        piglin: &dyn Mob,
        brain: &mut BrainState,
        world: &Arc<World>,
        new_target: &Arc<dyn EntityBase>,
    ) {
        let current = utils::get_living_entity_from_uuid_memory(brain, world, types::ANGRY_AT);
        let ctx = Self::visibility_ctx(piglin, brain, world);
        let keep_current = current.as_ref().is_some_and(|curr| {
            if Arc::ptr_eq(curr, new_target) {
                return true;
            }
            if !is_entity_attackable_ignoring_line_of_sight(&ctx, curr.as_ref()) {
                return false;
            }
            let pos = piglin.get_entity().pos.load();
            pos.squared_distance_to_vec(&curr.get_entity().pos.load())
                < pos.squared_distance_to_vec(&new_target.get_entity().pos.load())
        });
        if keep_current {
            return;
        }
        Self::set_anger_target(piglin, brain, world, new_target.as_ref());
    }

    fn broadcast_anger_target(
        world: &Arc<World>,
        target: &dyn EntityBase,
        nearby_adult_piglins: &[Arc<dyn EntityBase>],
    ) {
        let Some(target_arc) = Self::find_entity_arc(world, target) else {
            return;
        };
        let target_id = target_arc.get_entity().entity_id;

        for candidate in nearby_adult_piglins {
            if candidate.get_entity().entity_id == target_id {
                continue;
            }
            let Some(other_mob) = candidate.get_mob() else {
                continue;
            };
            if let Some(hoglin) = target_arc.get_mob().and_then(|m| m.as_hoglin()) {
                let can_hunt = other_mob.as_piglin().is_some_and(PiglinEntity::can_hunt);
                if !can_hunt || !hoglin.can_be_hunted() {
                    continue;
                }
            }
            other_mob.get_mob_entity().with_brain(other_mob, |brain| {
                Self::set_anger_target_if_closer_than_current(other_mob, brain, world, &target_arc);
            });
        }
    }

    fn broadcast_universal_anger(world: &Arc<World>, nearby_adult_piglins: &[Arc<dyn EntityBase>]) {
        for candidate in nearby_adult_piglins {
            let Some(other_mob) = candidate.get_mob() else {
                continue;
            };
            other_mob.get_mob_entity().with_brain(other_mob, |brain| {
                if let Some(player) = brain.get(types::NEAREST_VISIBLE_ATTACKABLE_PLAYER).cloned() {
                    Self::set_anger_target(other_mob, brain, world, player.as_ref());
                }
            });
        }
    }

    fn broadcast_retreat(
        visible_adult_piglins: &[Arc<dyn EntityBase>],
        target: &Arc<dyn EntityBase>,
    ) {
        for candidate in visible_adult_piglins {
            let Some(other_piglin) = candidate.get_mob().and_then(|m| m.as_piglin()) else {
                continue;
            };
            Self::retreat_from_nearest_target(other_piglin, target);
        }
    }

    fn retreat_from_nearest_target(piglin: &PiglinEntity, new_avoid_target: &Arc<dyn EntityBase>) {
        piglin.mob_entity.with_brain(piglin, |brain| {
            let nearest = utils::get_nearest_target(
                piglin,
                brain.get(types::AVOID_TARGET).cloned(),
                Arc::clone(new_avoid_target),
            );
            let nearest = utils::get_nearest_target(
                piglin,
                brain.get(types::ATTACK_TARGET).cloned(),
                nearest,
            );
            Self::set_avoid_target_and_dont_hunt_for_a_while(piglin, brain, nearest);
        });
    }

    fn set_avoid_target_and_dont_hunt_for_a_while(
        piglin: &dyn Mob,
        brain: &mut BrainState,
        target: Arc<dyn EntityBase>,
    ) {
        brain.erase(types::ANGRY_AT.id());
        brain.erase(types::ATTACK_TARGET.id());
        brain.erase(types::WALK_TARGET.id());
        let expiry = piglin
            .get_random()
            .random_range(Self::RETREAT_DURATION_MIN..=Self::RETREAT_DURATION_MAX);
        brain.set_with_expiry(types::AVOID_TARGET, target, i64::from(expiry));
        Self::dont_kill_any_more_hoglins_for_a_while(piglin, brain);
    }

    fn dont_kill_any_more_hoglins_for_a_while(mob: &dyn Mob, brain: &mut BrainState) {
        let expiry = mob
            .get_random()
            .random_range(Self::MIN_TIME_BETWEEN_HUNTS..=Self::MAX_TIME_BETWEEN_HUNTS);
        brain.set_with_expiry(types::HUNTED_RECENTLY, true, i64::from(expiry));
    }

    fn find_entity_arc(world: &Arc<World>, target: &dyn EntityBase) -> Option<Arc<dyn EntityBase>> {
        world.get_entity_by_uuid(target.get_entity().entity_uuid)
    }

    fn visibility_ctx<'a>(
        mob: &'a dyn Mob,
        state: &'a BrainState,
        world: &'a Arc<World>,
    ) -> VisibilityContext<'a> {
        VisibilityContext {
            state,
            world,
            mob,
            follow_range: mob
                .get_mob_entity()
                .living_entity
                .get_attribute_value(&Attributes::FOLLOW_RANGE),
        }
    }

    fn is_baby_riding_baby(piglin: &PiglinEntity) -> bool {
        if !piglin.is_baby() {
            return false;
        }
        let Some(vehicle) = piglin.get_entity().get_vehicle() else {
            return false;
        };
        let entity_type = vehicle.get_entity().entity_type;
        (entity_type == &EntityType::PIGLIN || entity_type == &EntityType::HOGLIN)
            && vehicle
                .get_living_entity()
                .is_some_and(LivingEntity::is_baby)
    }

    fn is_near_zombified_in_brain(mob: &dyn Mob, brain: &BrainState) -> bool {
        let Some(zombified) = brain.get(types::NEAREST_VISIBLE_ZOMBIFIED) else {
            return false;
        };
        mob.get_entity()
            .pos
            .load()
            .squared_distance_to_vec(&zombified.get_entity().pos.load())
            < Self::DESIRED_DISTANCE_FROM_ZOMBIFIED * Self::DESIRED_DISTANCE_FROM_ZOMBIFIED
    }

    pub(super) fn anger_target(tick: &BrainTick<'_>) -> Option<Arc<dyn EntityBase>> {
        utils::get_living_entity_from_uuid_memory(tick.state, tick.world, types::ANGRY_AT).filter(
            |target| {
                is_entity_attackable_ignoring_line_of_sight(&tick.visibility(), target.as_ref())
            },
        )
    }

    fn find_nearest_valid_attack_target(tick: &BrainTick<'_>) -> Option<Arc<dyn EntityBase>> {
        if Self::is_near_zombified_in_brain(tick.mob, tick.state) {
            return None;
        }

        if let Some(angry_at) = Self::anger_target(tick) {
            return Some(angry_at);
        }

        if tick.state.has_memory_value(types::UNIVERSAL_ANGER.id())
            && let Some(player) = tick.state.get(types::NEAREST_VISIBLE_ATTACKABLE_PLAYER)
        {
            return Some(Arc::clone(player) as Arc<dyn EntityBase>);
        }

        if let Some(nemesis) = tick.state.get(types::NEAREST_VISIBLE_NEMESIS) {
            return Some(Arc::clone(nemesis));
        }

        if let Some(player_no_gold) = tick
            .state
            .get(types::NEAREST_TARGETABLE_PLAYER_NOT_WEARING_GOLD)
            && !Self::is_wearing_safe_armor(&player_no_gold.living_entity)
            && is_entity_attackable(&tick.visibility(), player_no_gold.as_ref())
        {
            return Some(Arc::clone(player_no_gold) as Arc<dyn EntityBase>);
        }

        None
    }

    fn is_nearest_valid_attack_target(tick: &BrainTick<'_>, target: &Arc<dyn EntityBase>) -> bool {
        Self::find_nearest_valid_attack_target(tick)
            .is_some_and(|nearest| Arc::ptr_eq(&nearest, target))
    }

    fn hoglins_outnumber_piglins(brain: &BrainState) -> bool {
        let piglin_count = brain
            .get(types::VISIBLE_ADULT_PIGLIN_COUNT)
            .copied()
            .unwrap_or(0)
            + 1;
        let hoglin_count = brain
            .get(types::VISIBLE_ADULT_HOGLIN_COUNT)
            .copied()
            .unwrap_or(0);
        hoglin_count > piglin_count
    }

    fn wants_to_stop_fleeing(brain: &BrainState) -> bool {
        let Some(avoided) = brain.get(types::AVOID_TARGET) else {
            return true;
        };
        let avoided_type = avoided.get_entity().entity_type;
        if avoided_type == &EntityType::HOGLIN {
            return !Self::hoglins_outnumber_piglins(brain);
        }
        if Self::is_zombified(avoided_type) {
            return brain
                .get(types::NEAREST_VISIBLE_ZOMBIFIED)
                .is_none_or(|visible| {
                    visible.get_entity().entity_id != avoided.get_entity().entity_id
                });
        }
        false
    }

    fn wants_to_stop_riding(tick: &BrainTick<'_>, vehicle: &Arc<dyn EntityBase>) -> bool {
        let Some(mob) = vehicle.get_mob() else {
            return false;
        };
        let mob_entity = mob.get_mob_entity();
        let living = &mob_entity.living_entity;
        if !living.is_baby() || !living.is_alive() {
            return true;
        }
        if tick.state.has_memory_value(types::HURT_BY.id()) {
            return true;
        }
        if mob_entity.brain_has_memory_value(types::HURT_BY.id()) {
            return true;
        }
        living.entity.entity_type == &EntityType::PIGLIN && !living.entity.has_vehicle()
    }

    fn sees_player_holding_loved_item(brain: &BrainState) -> bool {
        brain.has_memory_value(types::NEAREST_PLAYER_HOLDING_WANTED_ITEM.id())
    }

    fn is_near_repellent(brain: &BrainState) -> bool {
        brain.has_memory_value(types::NEAREST_REPELLENT.id())
    }

    fn has_crossbow(mob: &dyn Mob) -> bool {
        let living = &mob.get_mob_entity().living_entity;
        living.held_item(mob).item.id == Item::CROSSBOW.id
            || living.off_hand_item(mob).item.id == Item::CROSSBOW.id
    }
}

fn activities(_mob: &dyn Mob) -> Vec<ActivityData> {
    vec![
        init_core_activity(),
        init_idle_activity(),
        init_admire_item_activity(),
        init_fight_activity(),
        init_celebrate_activity(),
        init_retreat_activity(),
        init_ride_hoglin_activity(),
    ]
}

fn init_core_activity() -> ActivityData {
    ActivityData::with_priority_start(
        Activity::Core,
        0,
        vec![
            Box::new(Timed::new(LookAtTargetSink::new(45, 90))),
            Box::new(Timed::new(MoveToTargetSink::default())),
            Box::new(door::interact_with_door::create()),
            Box::new(baby_avoid_nemesis()),
            Box::new(avoid_zombified()),
            Box::new(stop_holding_item_if_no_longer_admiring()),
            Box::new(start_admiring_item_if_seen(PiglinAi::ADMIRE_DURATION)),
            Box::new(start_celebrating_if_target_dead::create(
                PiglinAi::CELEBRATION_TIME,
                |tick, target| {
                    PiglinAi::wants_to_dance(
                        tick.world.get_world_age(),
                        target.get_entity().entity_type,
                    )
                },
            )),
            Box::new(stop_being_angry_if_target_dead::create()),
        ],
    )
}

fn init_idle_activity() -> ActivityData {
    ActivityData::with_priority_start(
        Activity::Idle,
        10,
        vec![
            Box::new(set_entity_look_target::create(
                PiglinAi::is_entity_player_holding_loved_item,
                PiglinAi::MAX_LOOK_DIST_FOR_PLAYER_HOLDING_LOVED_ITEM,
            )),
            Box::new(start_attacking::create_with_reason(
                |tick| !tick.mob.get_mob_entity().living_entity.is_baby(),
                PiglinAi::find_nearest_valid_attack_target,
                |target| {
                    if target.get_player().is_some() {
                        TargetReason::ClosestPlayer
                    } else {
                        TargetReason::ClosestEntity
                    }
                },
            )),
            Box::new(start_hunting_hoglin()),
            Box::new(avoid_repellent()),
            Box::new(baby_sometimes_ride_baby_hoglin()),
            Box::new(create_idle_look_behaviors()),
            Box::new(create_idle_movement_behaviors()),
            Box::new(set_look_and_interact::create(&EntityType::PLAYER, 4)),
        ],
    )
}

fn init_fight_activity() -> ActivityData {
    ActivityData::with_gate_memory(
        Activity::Fight,
        10,
        vec![
            Box::new(stop_attacking_if_target_invalid::create_with_target_events(
                |tick, target| {
                    if PiglinAi::is_near_zombified_in_brain(tick.mob, tick.state) {
                        return true;
                    }
                    if tick.state.attack_target_is_plugin_override {
                        return false;
                    }
                    !PiglinAi::is_nearest_valid_attack_target(tick, target)
                },
                |_, _| {},
            )),
            Box::new(one_shot::sequence(
                "TriggerIfHasCrossbow",
                |tick| PiglinAi::has_crossbow(tick.mob),
                back_up_if_too_close::create(
                    PiglinAi::MIN_DESIRED_DIST_FROM_TARGET_WHEN_HOLDING_CROSSBOW,
                    PiglinAi::SPEED_WHEN_STRAFING_BACK_FROM_TARGET,
                ),
            )),
            Box::new(
                super::super::ai::brain::behavior::set_walk_target_from_attack_target_if_target_out_of_reach::create(
                    |_| 1.0,
                ),
            ),
            Box::new(spear_approach::SpearApproach::behavior(1.0, 10.0)),
            Box::new(spear_attack::SpearAttack::behavior(1.0, 1.0, 2.0)),
            Box::new(spear_retreat::SpearRetreat::behavior(1.0)),
            Box::new(melee_attack::create(PiglinAi::MELEE_ATTACK_COOLDOWN)),
            Box::new(CrossbowAttack::behavior()),
            Box::new(remember_if_hoglin_was_killed()),
        ],
        types::ATTACK_TARGET.id(),
    )
}

fn init_celebrate_activity() -> ActivityData {
    ActivityData::with_gate_memory(
        Activity::Celebrate,
        10,
        vec![
            Box::new(avoid_repellent()),
            Box::new(set_entity_look_target::create(
                PiglinAi::is_entity_player_holding_loved_item,
                PiglinAi::MAX_LOOK_DIST_FOR_PLAYER_HOLDING_LOVED_ITEM,
            )),
            Box::new(start_attacking::create_with_reason(
                |tick| !tick.mob.get_mob_entity().living_entity.is_baby(),
                PiglinAi::find_nearest_valid_attack_target,
                |target| {
                    if target.get_player().is_some() {
                        TargetReason::ClosestPlayer
                    } else {
                        TargetReason::ClosestEntity
                    }
                },
            )),
            Box::new(one_shot::sequence(
                "CelebrateWalkNotDancing",
                |tick| !tick.mob.as_piglin().is_some_and(PiglinEntity::is_dancing),
                go_to_target_location::create(
                    types::CELEBRATE_LOCATION,
                    2,
                    PiglinAi::SPEED_MULTIPLIER_WHEN_GOING_TO_CELEBRATE_LOCATION,
                ),
            )),
            Box::new(one_shot::sequence(
                "CelebrateWalkDancing",
                |tick| tick.mob.as_piglin().is_some_and(PiglinEntity::is_dancing),
                go_to_target_location::create(
                    types::CELEBRATE_LOCATION,
                    4,
                    PiglinAi::SPEED_MULTIPLIER_WHEN_DANCING,
                ),
            )),
            Box::new(run_one(vec![
                (
                    Box::new(set_entity_look_target::for_type(
                        &EntityType::PIGLIN,
                        PiglinAi::MAX_LOOK_DIST,
                    )),
                    1,
                ),
                (
                    Box::new(random_stroll::stroll_with_distance(
                        PiglinAi::SPEED_MULTIPLIER_WHEN_DANCING,
                        2,
                        1,
                    )),
                    1,
                ),
                (Box::new(DoNothing::new(10, 20)), 1),
            ])),
        ],
        types::CELEBRATE_LOCATION.id(),
    )
}

fn init_admire_item_activity() -> ActivityData {
    ActivityData::with_gate_memory(
        Activity::AdmireItem,
        10,
        vec![
            Box::new(go_to_wanted_item::create_with(
                |tick| PiglinAi::is_not_holding_loved_item_in_off_hand(tick.mob),
                PiglinAi::SPEED_MULTIPLIER_WHEN_GOING_TO_WANTED_ITEM,
                true,
                PiglinAi::MAX_DISTANCE_TO_WALK_TO_ITEM,
            )),
            Box::new(stop_admiring_if_item_too_far_away(
                PiglinAi::MAX_DISTANCE_TO_WALK_TO_ITEM,
            )),
            Box::new(stop_admiring_if_tired_of_trying_to_reach_item(
                PiglinAi::MAX_TIME_TO_WALK_TO_ITEM,
                PiglinAi::HOW_LONG_TIME_TO_DISABLE_ADMIRE_WALKING_IF_CANT_REACH_ITEM,
            )),
        ],
        types::ADMIRING_ITEM.id(),
    )
}

fn init_retreat_activity() -> ActivityData {
    ActivityData::with_gate_memory(
        Activity::Avoid,
        10,
        vec![
            Box::new(crisis::set_walk_target_away_from::entity(
                types::AVOID_TARGET,
                PiglinAi::SPEED_MULTIPLIER_WHEN_AVOIDING,
                PiglinAi::DESIRED_DISTANCE_FROM_ENTITY_WHEN_AVOIDING,
                true,
            )),
            Box::new(create_idle_look_behaviors()),
            Box::new(create_idle_movement_behaviors()),
            Box::new(erase_memory_if::create(
                |tick| PiglinAi::wants_to_stop_fleeing(tick.state),
                types::AVOID_TARGET.id(),
            )),
        ],
        types::AVOID_TARGET.id(),
    )
}

fn init_ride_hoglin_activity() -> ActivityData {
    let look_gate = one_shot::trigger_one_shuffled(
        "RideLookBehaviors",
        create_look_one_shots()
            .into_iter()
            .chain([(OneShot::new("KeepRiding", Vec::new(), |_| true), 1)])
            .map(|(shot, weight)| {
                let mut shot = shot;
                let trigger: crate::entity::ai::brain::behavior::Trigger =
                    Box::new(move |tick| shot.try_start(tick));
                (trigger, weight)
            })
            .collect(),
    );

    ActivityData::with_gate_memory(
        Activity::Ride,
        10,
        vec![
            Box::new(dismount_or_skip_mounting::create(
                PiglinAi::MAX_WALK_DISTANCE_TO_START_RIDING,
                PiglinAi::wants_to_stop_riding,
            )),
            Box::new(mount::create(PiglinAi::SPEED_MULTIPLIER_WHEN_MOUNTING)),
            Box::new(set_entity_look_target::create(
                PiglinAi::is_entity_player_holding_loved_item,
                PiglinAi::MAX_LOOK_DIST,
            )),
            Box::new(one_shot::sequence(
                "RidePassengerLook",
                |tick| tick.mob.get_entity().has_vehicle(),
                look_gate,
            )),
        ],
        types::RIDE_TARGET.id(),
    )
}

fn create_look_one_shots() -> [(OneShot, i32); 3] {
    [
        (
            set_entity_look_target::for_type(&EntityType::PLAYER, PiglinAi::MAX_LOOK_DIST),
            1,
        ),
        (
            set_entity_look_target::for_type(&EntityType::PIGLIN, PiglinAi::MAX_LOOK_DIST),
            1,
        ),
        (set_entity_look_target::any(PiglinAi::MAX_LOOK_DIST), 1),
    ]
}

fn create_idle_look_behaviors() -> crate::entity::ai::brain::behavior::GateBehavior {
    let mut list: Vec<(Box<dyn BehaviorControl>, i32)> = create_look_one_shots()
        .into_iter()
        .map(|(shot, w)| (Box::new(shot) as Box<dyn BehaviorControl>, w))
        .collect();
    list.push((Box::new(DoNothing::new(30, 60)), 1));
    run_one(list)
}

fn create_idle_movement_behaviors() -> crate::entity::ai::brain::behavior::GateBehavior {
    run_one(vec![
        (
            Box::new(random_stroll::stroll(
                PiglinAi::SPEED_MULTIPLIER_WHEN_IDLING,
            )),
            2,
        ),
        (
            Box::new(interact_with::of(
                &EntityType::PIGLIN,
                PiglinAi::INTERACTION_RANGE,
                types::INTERACTION_TARGET,
                PiglinAi::SPEED_MULTIPLIER_WHEN_IDLING,
                2,
            )),
            2,
        ),
        (
            Box::new(one_shot::sequence(
                "IdleWalkToLookTarget",
                |tick| !PiglinAi::sees_player_holding_loved_item(tick.state),
                set_walk_target_from_look_target::create(PiglinAi::SPEED_MULTIPLIER_WHEN_IDLING, 3),
            )),
            2,
        ),
        (Box::new(DoNothing::new(30, 60)), 1),
    ])
}

fn avoid_repellent() -> OneShot {
    crisis::set_walk_target_away_from::pos(
        types::NEAREST_REPELLENT,
        PiglinAi::SPEED_MULTIPLIER_WHEN_RETREATING,
        8,
        false,
    )
}

fn baby_avoid_nemesis() -> OneShot {
    copy_memory_with_expiry::create(
        |tick| tick.mob.get_mob_entity().living_entity.is_baby(),
        types::NEAREST_VISIBLE_NEMESIS,
        types::AVOID_TARGET,
        PiglinAi::BABY_AVOID_NEMESIS_DURATION_MIN,
        PiglinAi::BABY_AVOID_NEMESIS_DURATION_MAX,
    )
}

fn avoid_zombified() -> OneShot {
    copy_memory_with_expiry::create(
        |tick| PiglinAi::is_near_zombified_in_brain(tick.mob, tick.state),
        types::NEAREST_VISIBLE_ZOMBIFIED,
        types::AVOID_TARGET,
        PiglinAi::AVOID_ZOMBIFIED_DURATION_MIN,
        PiglinAi::AVOID_ZOMBIFIED_DURATION_MAX,
    )
}

fn baby_sometimes_ride_baby_hoglin() -> OneShot {
    let mut ticks_until_next_start = 0i32;
    OneShot::new(
        "BabySometimesRideBabyHoglin",
        vec![
            (
                types::NEAREST_VISIBLE_BABY_HOGLIN.id(),
                MemoryStatus::ValuePresent,
            ),
            (types::RIDE_TARGET.id(), MemoryStatus::ValueAbsent),
        ],
        move |tick| {
            if !tick.mob.get_mob_entity().living_entity.is_baby() {
                return false;
            }
            if ticks_until_next_start == 0 {
                ticks_until_next_start = tick.mob.get_random().random_range(
                    PiglinAi::RIDE_START_INTERVAL_MIN..=PiglinAi::RIDE_START_INTERVAL_MAX,
                ) - 1;
                return false;
            }
            ticks_until_next_start -= 1;
            if ticks_until_next_start != 0 {
                return false;
            }
            let Some(baby_hoglin) = tick.state.get(types::NEAREST_VISIBLE_BABY_HOGLIN).cloned()
            else {
                return false;
            };
            let duration = tick
                .mob
                .get_random()
                .random_range(PiglinAi::RIDE_DURATION_MIN..=PiglinAi::RIDE_DURATION_MAX);
            tick.state
                .set_with_expiry(types::RIDE_TARGET, baby_hoglin, i64::from(duration));
            true
        },
    )
}

fn start_admiring_item_if_seen(admire_duration: i32) -> OneShot {
    OneShot::new(
        "StartAdmiringItemIfSeen",
        vec![
            (
                types::NEAREST_VISIBLE_WANTED_ITEM.id(),
                MemoryStatus::ValuePresent,
            ),
            (types::ADMIRING_ITEM.id(), MemoryStatus::ValueAbsent),
            (types::ADMIRING_DISABLED.id(), MemoryStatus::ValueAbsent),
            (
                types::DISABLE_WALK_TO_ADMIRE_ITEM.id(),
                MemoryStatus::ValueAbsent,
            ),
        ],
        move |tick| {
            let Some(item_entity) = tick.state.get(types::NEAREST_VISIBLE_WANTED_ITEM) else {
                return false;
            };
            let Some(item) = item_entity.get_item_entity() else {
                return false;
            };
            let is_loved = {
                let stack = item
                    .get_item_stack()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                PiglinAi::is_loved_item(&stack)
            };
            if !is_loved {
                return false;
            }
            tick.state
                .set_with_expiry(types::ADMIRING_ITEM, true, i64::from(admire_duration));
            true
        },
    )
}

fn stop_holding_item_if_no_longer_admiring() -> OneShot {
    OneShot::new(
        "StopHoldingItemIfNoLongerAdmiring",
        vec![(types::ADMIRING_ITEM.id(), MemoryStatus::ValueAbsent)],
        move |tick| {
            let off_hand = tick
                .mob
                .get_mob_entity()
                .living_entity
                .off_hand_item(tick.mob);
            if off_hand.is_empty() || off_hand.get_data_component::<BlocksAttacksImpl>().is_some() {
                return false;
            }
            tick.defer(|mob| {
                if let Some(piglin) = mob.as_piglin()
                    && !PiglinAi::is_admiring_item(piglin)
                {
                    PiglinAi::stop_holding_off_hand_item(piglin, true);
                }
            });
            true
        },
    )
}

fn stop_admiring_if_item_too_far_away(max_distance_to_walk: i32) -> OneShot {
    let max_dist_sq = f64::from(max_distance_to_walk * max_distance_to_walk);
    OneShot::new(
        "StopAdmiringIfItemTooFarAway",
        vec![
            (types::ADMIRING_ITEM.id(), MemoryStatus::ValuePresent),
            (
                types::NEAREST_VISIBLE_WANTED_ITEM.id(),
                MemoryStatus::Registered,
            ),
        ],
        move |tick| {
            if !tick
                .mob
                .get_mob_entity()
                .living_entity
                .off_hand_item(tick.mob)
                .is_empty()
            {
                return false;
            }
            let too_far = tick
                .state
                .get(types::NEAREST_VISIBLE_WANTED_ITEM)
                .is_none_or(|item| {
                    item.get_entity()
                        .pos
                        .load()
                        .squared_distance_to_vec(&tick.mob.get_entity().pos.load())
                        >= max_dist_sq
                });
            if too_far {
                tick.state.erase(types::ADMIRING_ITEM.id());
                true
            } else {
                false
            }
        },
    )
}

fn stop_admiring_if_tired_of_trying_to_reach_item(
    max_time_to_reach_item: i32,
    disable_time: i32,
) -> OneShot {
    OneShot::new(
        "StopAdmiringIfTiredOfTryingToReachItem",
        vec![
            (types::ADMIRING_ITEM.id(), MemoryStatus::ValuePresent),
            (
                types::NEAREST_VISIBLE_WANTED_ITEM.id(),
                MemoryStatus::ValuePresent,
            ),
            (
                types::TIME_TRYING_TO_REACH_ADMIRE_ITEM.id(),
                MemoryStatus::Registered,
            ),
            (
                types::DISABLE_WALK_TO_ADMIRE_ITEM.id(),
                MemoryStatus::Registered,
            ),
        ],
        move |tick| {
            if !tick
                .mob
                .get_mob_entity()
                .living_entity
                .off_hand_item(tick.mob)
                .is_empty()
            {
                return false;
            }
            let elapsed = tick
                .state
                .get(types::TIME_TRYING_TO_REACH_ADMIRE_ITEM)
                .copied();
            match elapsed {
                None => {
                    tick.state.set(types::TIME_TRYING_TO_REACH_ADMIRE_ITEM, 0);
                }
                Some(time) if time > max_time_to_reach_item => {
                    tick.state.erase(types::ADMIRING_ITEM.id());
                    tick.state
                        .erase(types::TIME_TRYING_TO_REACH_ADMIRE_ITEM.id());
                    tick.state.set_with_expiry(
                        types::DISABLE_WALK_TO_ADMIRE_ITEM,
                        true,
                        i64::from(disable_time),
                    );
                }
                Some(time) => {
                    tick.state
                        .set(types::TIME_TRYING_TO_REACH_ADMIRE_ITEM, time + 1);
                }
            }
            true
        },
    )
}

fn start_hunting_hoglin() -> OneShot {
    OneShot::new(
        "StartHuntingHoglin",
        vec![
            (
                types::NEAREST_VISIBLE_HUNTABLE_HOGLIN.id(),
                MemoryStatus::ValuePresent,
            ),
            (types::ANGRY_AT.id(), MemoryStatus::ValueAbsent),
            (types::HUNTED_RECENTLY.id(), MemoryStatus::ValueAbsent),
            (
                types::NEAREST_VISIBLE_ADULT_PIGLINS.id(),
                MemoryStatus::Registered,
            ),
        ],
        move |tick| {
            let Some(piglin) = tick.mob.as_piglin() else {
                return false;
            };
            if !piglin.can_hunt() || piglin.is_baby() {
                return false;
            }
            let visible_adults = tick
                .state
                .get(types::NEAREST_VISIBLE_ADULT_PIGLINS)
                .cloned()
                .unwrap_or_default();
            if visible_adults.iter().any(|other| {
                other.get_mob().is_some_and(|mob| {
                    mob.get_mob_entity()
                        .brain_has_memory_value(types::HUNTED_RECENTLY.id())
                })
            }) {
                return false;
            }
            let Some(hoglin) = tick
                .state
                .get(types::NEAREST_VISIBLE_HUNTABLE_HOGLIN)
                .cloned()
            else {
                return false;
            };
            PiglinAi::set_anger_target(tick.mob, tick.state, tick.world, hoglin.as_ref());
            PiglinAi::dont_kill_any_more_hoglins_for_a_while(tick.mob, tick.state);
            let nearby_adults = tick
                .state
                .get(types::NEARBY_ADULT_PIGLINS)
                .cloned()
                .unwrap_or_default();

            let world = Arc::clone(tick.world);
            tick.defer(move |_mob| {
                PiglinAi::broadcast_anger_target(&world, hoglin.as_ref(), &nearby_adults);
                for other in visible_adults {
                    if let Some(other_mob) = other.get_mob() {
                        other_mob.get_mob_entity().with_brain(other_mob, |brain| {
                            PiglinAi::dont_kill_any_more_hoglins_for_a_while(other_mob, brain);
                        });
                    }
                }
            });
            true
        },
    )
}

fn remember_if_hoglin_was_killed() -> OneShot {
    OneShot::new(
        "RememberIfHoglinWasKilled",
        vec![
            (types::ATTACK_TARGET.id(), MemoryStatus::ValuePresent),
            (types::HUNTED_RECENTLY.id(), MemoryStatus::Registered),
        ],
        move |tick| {
            let Some(target) = tick.state.get(types::ATTACK_TARGET) else {
                return false;
            };
            if target.get_entity().entity_type == &EntityType::HOGLIN
                && target
                    .get_living_entity()
                    .is_some_and(LivingEntity::is_dead_or_dying)
            {
                PiglinAi::dont_kill_any_more_hoglins_for_a_while(tick.mob, tick.state);
            }
            true
        },
    )
}

#[cfg(test)]
mod tests {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::entity::EntityType;
    use pumpkin_data::environment_attribute::Activity;
    use pumpkin_data::item::Item;
    use pumpkin_data::item_stack::ItemStack;
    use pumpkin_data::sound::Sound;
    use pumpkin_util::GameMode;
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::math::vector3::Vector3;

    use super::*;
    use crate::entity::Entity;
    use crate::entity::ai::brain::memory::NearestVisibleLivingEntities;
    use crate::entity::ai::test_support::{java_sound_recipient, server, world_in_dimension};
    use crate::entity::mob::piglin::PiglinEntity;
    use crate::plugin::{BoxFuture, EventRwHandler, api::events::EventPriority};
    use crate::server::Server;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn spawn_piglin(world: &Arc<World>, x: f64) -> Result<Arc<PiglinEntity>, &'static str> {
        let piglin = PiglinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(x, 64.0, 0.5),
            &EntityType::PIGLIN,
        ));
        piglin.mob_entity.with_brain(piglin.as_ref(), |_| {});
        if !world.spawn_entity(piglin.clone()) {
            return Err("Failed to spawn piglin");
        }
        Ok(piglin)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn activity_priority_and_sound_selection_follow_vanilla_order() -> TestResult {
        let nether_folder = tempfile::tempdir()?;
        let world = world_in_dimension(&nether_folder, Dimension::THE_NETHER.clone());
        let srv_folder = tempfile::tempdir()?;
        let srv = server(&srv_folder).await?;
        let overworld = srv.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _stream) = java_sound_recipient(&srv, &overworld, "JealousPlayer")?;
        let piglin = spawn_piglin(&world, 0.5)?;
        let attacker = spawn_piglin(&world, 2.5)?;
        let avoider = spawn_piglin(&world, 2.5)?;
        let ride_target = spawn_piglin(&world, 2.5)?;

        // Populate every non-core gating memory simultaneously and strip down top-down.
        piglin.mob_entity.with_brain(piglin.as_ref(), |brain| {
            brain.set(types::ADMIRING_ITEM, true);
            brain.set(types::ATTACK_TARGET, attacker.clone());
            brain.set(types::AVOID_TARGET, avoider.clone());
            brain.set(types::CELEBRATE_LOCATION, BlockPos::new(0, 64, 0));
            brain.set(types::RIDE_TARGET, ride_target.clone());
        });

        let cases: [(&str, Activity, Option<Sound>); 6] = [
            (
                "AdmireItem",
                Activity::AdmireItem,
                Some(Sound::EntityPiglinAdmiringItem),
            ),
            ("Fight", Activity::Fight, Some(Sound::EntityPiglinAngry)),
            ("Avoid", Activity::Avoid, Some(Sound::EntityPiglinRetreat)),
            (
                "Celebrate",
                Activity::Celebrate,
                Some(Sound::EntityPiglinCelebrate),
            ),
            ("Ride", Activity::Ride, Some(Sound::EntityPiglinAmbient)),
            ("Idle", Activity::Idle, Some(Sound::EntityPiglinAmbient)),
        ];

        for (i, (label, expected_activity, expected_sound)) in cases.iter().enumerate() {
            PiglinAi::update_activity(&piglin);
            let active = piglin.mob_entity.with_brain(piglin.as_ref(), |brain| {
                brain.get_active_non_core_activity()
            });
            assert_eq!(
                active,
                Some(*expected_activity),
                "priority failed at {label}"
            );
            assert_eq!(piglin.previous_activity.load(), *expected_activity);
            assert_eq!(
                PiglinAi::get_sound_for_current_activity(&piglin),
                *expected_sound
            );

            let memory_to_clear = match i {
                0 => Some(types::ADMIRING_ITEM.id()),
                1 => Some(types::ATTACK_TARGET.id()),
                2 => Some(types::AVOID_TARGET.id()),
                3 => Some(types::CELEBRATE_LOCATION.id()),
                4 => Some(types::RIDE_TARGET.id()),
                _ => None,
            };
            if let Some(mem) = memory_to_clear {
                piglin.mob_entity.with_brain(piglin.as_ref(), |brain| {
                    brain.erase(mem);
                });
            }
        }

        // Idle sound precedence: Jealous over Repellent over Ambient, and converting overrides
        // non-Fight activities with Retreat.
        piglin.mob_entity.with_brain(piglin.as_ref(), |brain| {
            brain.set(types::NEAREST_REPELLENT, BlockPos::new(1, 64, 1));
        });
        assert_eq!(
            PiglinAi::get_sound_for_current_activity(&piglin),
            Some(Sound::EntityPiglinRetreat)
        );
        piglin.mob_entity.with_brain(piglin.as_ref(), |brain| {
            brain.set(types::NEAREST_PLAYER_HOLDING_WANTED_ITEM, player);
        });
        assert_eq!(
            PiglinAi::get_sound_for_current_activity(&piglin),
            Some(Sound::EntityPiglinJealous)
        );

        let overworld = srv.get_world_from_dimension(&Dimension::OVERWORLD);
        let converting = spawn_piglin(&overworld, 0.5)?;
        assert!(converting.is_converting(&overworld));
        assert_eq!(
            PiglinAi::get_sound_for_current_activity(&converting),
            Some(Sound::EntityPiglinRetreat)
        );
        converting
            .mob_entity
            .with_brain(converting.as_ref(), |brain| {
                brain.set(types::ATTACK_TARGET, attacker.clone());
            });
        PiglinAi::update_activity(&converting);
        assert_eq!(
            PiglinAi::get_sound_for_current_activity(&converting),
            Some(Sound::EntityPiglinAngry)
        );

        world.level.shutdown().await;
        srv.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn is_wearing_safe_armor_checks_only_safe_armor_tag() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());
        let piglin = spawn_piglin(&world, 0.5)?;

        assert!(!PiglinAi::is_wearing_safe_armor(
            &piglin.mob_entity.living_entity
        ));

        piglin.mob_entity.set_item_slot(
            &EquipmentSlot::MAIN_HAND,
            ItemStack::new(1, &Item::GOLD_INGOT),
        );
        assert!(!PiglinAi::is_wearing_safe_armor(
            &piglin.mob_entity.living_entity
        ));

        piglin.mob_entity.set_item_slot(
            &EquipmentSlot::CHEST,
            ItemStack::new(1, &Item::IRON_CHESTPLATE),
        );
        assert!(!PiglinAi::is_wearing_safe_armor(
            &piglin.mob_entity.living_entity
        ));

        piglin
            .mob_entity
            .set_item_slot(&EquipmentSlot::FEET, ItemStack::new(1, &Item::GOLDEN_BOOTS));
        assert!(PiglinAi::is_wearing_safe_armor(
            &piglin.mob_entity.living_entity
        ));

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn pickup_rules_handle_nuggets_barter_currency_and_food_cooldown() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());
        let adult = spawn_piglin(&world, 0.5)?;
        let baby = spawn_piglin(&world, 2.5)?;
        baby.set_baby(true);

        let nuggets = ItemStack::new(5, &Item::GOLD_NUGGET);
        let leather = ItemStack::new(1, &Item::LEATHER);
        let gold_ingot = ItemStack::new(2, &Item::GOLD_INGOT);
        let porkchop = ItemStack::new(1, &Item::COOKED_PORKCHOP);

        assert!(PiglinAi::wants_to_pickup(&adult, &nuggets));
        assert!(PiglinAi::wants_to_pickup(&baby, &nuggets));
        assert!(!PiglinAi::wants_to_pickup(&baby, &leather));

        assert!(PiglinAi::wants_to_pickup(&adult, &gold_ingot));
        assert!(PiglinAi::wants_to_pickup(&baby, &gold_ingot));

        let soul_torch = ItemStack::new(1, &Item::SOUL_TORCH);
        assert!(!PiglinAi::wants_to_pickup(&adult, &soul_torch));

        // Holding a loved item in offhand blocks another barter currency; clearing offhand restores it.
        adult.hold_in_off_hand(ItemStack::new(1, &Item::GOLD_INGOT));
        assert!(!PiglinAi::wants_to_pickup(&adult, &gold_ingot));
        adult
            .mob_entity
            .set_item_slot(&EquipmentSlot::OFF_HAND, ItemStack::EMPTY.clone());
        assert!(PiglinAi::wants_to_pickup(&adult, &gold_ingot));

        // `ADMIRING_DISABLED` only blocks pickup while `ATTACK_TARGET` is also set.
        adult.mob_entity.with_brain(adult.as_ref(), |brain| {
            brain.set(types::ADMIRING_DISABLED, true);
        });
        assert!(PiglinAi::wants_to_pickup(&adult, &gold_ingot));
        adult.mob_entity.with_brain(adult.as_ref(), |brain| {
            brain.set(types::ATTACK_TARGET, baby.clone());
        });
        assert!(!PiglinAi::wants_to_pickup(&adult, &gold_ingot));
        adult.mob_entity.with_brain(adult.as_ref(), |brain| {
            brain.erase(types::ADMIRING_DISABLED.id());
            brain.erase(types::ATTACK_TARGET.id());
        });

        // Adult wants food when not ATE_RECENTLY and inventory has space; ATE_RECENTLY blocks food.
        assert!(PiglinAi::wants_to_pickup(&adult, &porkchop));
        adult.mob_entity.with_brain(adult.as_ref(), |brain| {
            brain.set_with_expiry(types::ATE_RECENTLY, true, 200);
        });
        assert!(!PiglinAi::wants_to_pickup(&adult, &porkchop));

        let crossbow = ItemStack::new(1, &Item::CROSSBOW);
        adult.hold_in_main_hand(ItemStack::new(1, &Item::DIAMOND_SWORD));
        baby.hold_in_main_hand(ItemStack::new(1, &Item::DIAMOND_SWORD));

        // Adults swap non-wanted weapons for preferred weapons (`crossbow`), babies do not.
        assert!(PiglinAi::wants_to_pickup(&adult, &crossbow));
        assert!(!PiglinAi::wants_to_pickup(&baby, &crossbow));

        // Whole-stack pickup puts GOLD_NUGGET into the 8-slot inventory rather than offhand.
        let nugget_entity = ItemEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(0.5, 64.0, 0.5),
                &EntityType::ITEM,
            ),
            nuggets,
        );
        PiglinAi::pick_up_item(&adult, &nugget_entity);
        assert!(nugget_entity.get_entity().is_removed());
        assert_eq!(
            adult.get_slot(300).map(|s| (s.item.id, s.item_count)),
            Some((Item::GOLD_NUGGET.id, 5))
        );
        assert!(adult.off_hand_item().is_empty());

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anger_nearby_piglins_line_of_sight_and_universal_anger_rules() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::THE_NETHER);
        let (player, _stream) = java_sound_recipient(&server, &world, "PiglinThief")?;
        player.get_entity().pos.store(Vector3::new(0.5, 64.0, 0.5));
        player.get_entity().refresh_dimensions();

        let idle_seeing = spawn_piglin(&world, 4.0)?;
        let idle_blind = spawn_piglin(&world, 6.0)?;
        let busy_seeing = spawn_piglin(&world, 5.0)?;

        let player_arc: Arc<dyn EntityBase> = player.clone();
        idle_seeing
            .mob_entity
            .with_brain(idle_seeing.as_ref(), |brain| {
                brain.set(
                    types::NEAREST_VISIBLE_LIVING_ENTITIES,
                    NearestVisibleLivingEntities::new(vec![player_arc.clone()]),
                );
            });
        busy_seeing
            .mob_entity
            .with_brain(busy_seeing.as_ref(), |brain| {
                brain.set(
                    types::NEAREST_VISIBLE_LIVING_ENTITIES,
                    NearestVisibleLivingEntities::new(vec![player_arc]),
                );
                brain.set(types::ADMIRING_ITEM, true);
            });
        PiglinAi::update_activity(&idle_seeing);
        PiglinAi::update_activity(&idle_blind);
        PiglinAi::update_activity(&busy_seeing);

        // `only_if_they_see_the_player = true` must anger only the idle piglin that sees player.
        PiglinAi::anger_nearby_piglins(&world, &player, true);
        assert_eq!(
            idle_seeing
                .mob_entity
                .with_brain(idle_seeing.as_ref(), |b| b.get(types::ANGRY_AT).copied()),
            Some(player.get_entity().entity_uuid)
        );
        assert!(
            idle_blind
                .mob_entity
                .with_brain(idle_blind.as_ref(), |b| b.get(types::ANGRY_AT).is_none())
        );
        assert!(
            busy_seeing
                .mob_entity
                .with_brain(busy_seeing.as_ref(), |b| b.get(types::ANGRY_AT).is_none())
        );

        // `only_if_they_see_the_player = false` (breaking a guarded block) bypasses line-of-sight.
        PiglinAi::anger_nearby_piglins(&world, &player, false);
        assert_eq!(
            idle_blind
                .mob_entity
                .with_brain(idle_blind.as_ref(), |b| b.get(types::ANGRY_AT).copied()),
            Some(player.get_entity().entity_uuid)
        );

        // Creative players are ignored as direct anger targets when universal_anger is disabled.
        let calm_piglin = spawn_piglin(&world, 7.0)?;
        PiglinAi::update_activity(&calm_piglin);
        assert!(player.set_gamemode(GameMode::Creative));
        PiglinAi::anger_nearby_piglins(&world, &player, false);
        assert!(
            calm_piglin
                .mob_entity
                .with_brain(calm_piglin.as_ref(), |b| b.get(types::ANGRY_AT).is_none())
        );

        server.shutdown().await;
        Ok(())
    }

    struct BarterOverride {
        cancel: bool,
        custom_item: Option<&'static Item>,
    }

    impl EventRwHandler<PiglinBarterEvent> for BarterOverride {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PiglinBarterEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                assert_eq!(event.input_item.item.id, Item::GOLD_INGOT.id);
                if self.cancel {
                    event.cancelled = true;
                } else if let Some(item) = self.custom_item {
                    event.outcome = vec![ItemStack::new(2, item)];
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_holding_offhand_item_fires_barter_event_and_respects_cancellation() -> TestResult
    {
        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::THE_NETHER);
        let piglin = spawn_piglin(&world, 0.5)?;

        // Death interrupt (`bartering_enabled = false`) drops nothing for a gold ingot.
        piglin.hold_in_off_hand(ItemStack::new(1, &Item::GOLD_INGOT));
        PiglinAi::stop_holding_off_hand_item(&piglin, false);
        assert!(piglin.off_hand_item().is_empty());
        assert!(
            !world
                .entities
                .load()
                .iter()
                .any(|entity| entity.get_item_entity().is_some())
        );

        // Cancelled `PiglinBarterEvent` consumes offhand gold without throwing loot.
        srv.plugin_manager.register_blocking(
            Arc::new(BarterOverride {
                cancel: true,
                custom_item: None,
            }),
            EventPriority::Highest,
            None,
        );
        piglin.hold_in_off_hand(ItemStack::new(1, &Item::GOLD_INGOT));
        PiglinAi::stop_holding_off_hand_item(&piglin, true);
        assert!(piglin.off_hand_item().is_empty());
        assert!(
            !world
                .entities
                .load()
                .iter()
                .any(|entity| entity.get_item_entity().is_some())
        );

        // Non-cancelled override in a fresh server emits the custom outcome stack.
        srv.shutdown().await;

        let folder2 = tempfile::tempdir()?;
        let srv2 = server(&folder2).await?;
        let world2 = srv2.get_world_from_dimension(&Dimension::THE_NETHER);
        let piglin2 = spawn_piglin(&world2, 0.5)?;
        srv2.plugin_manager.register_blocking(
            Arc::new(BarterOverride {
                cancel: false,
                custom_item: Some(&Item::ENDER_PEARL),
            }),
            EventPriority::Highest,
            None,
        );
        piglin2.hold_in_off_hand(ItemStack::new(1, &Item::GOLD_INGOT));
        PiglinAi::stop_holding_off_hand_item(&piglin2, true);
        let dropped_pearls = world2.entities.load().iter().any(|entity| {
            entity.get_item_entity().is_some_and(|item_entity| {
                let stack = item_entity
                    .get_item_stack()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                stack.item.id == Item::ENDER_PEARL.id && stack.item_count == 2
            })
        });
        assert!(dropped_pearls);

        srv2.shutdown().await;
        Ok(())
    }

    struct CancelInventoryOpen {
        cancel: Arc<std::sync::atomic::AtomicBool>,
    }

    impl EventRwHandler<crate::plugin::api::events::inventory::inventory_open::InventoryOpenEvent>
        for CancelInventoryOpen
    {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut crate::plugin::api::events::inventory::inventory_open::InventoryOpenEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    event.cancelled = true;
                }
            })
        }
    }

    #[tokio::test]
    async fn nearest_item_sensor_respects_brain_memories_while_brain_is_locked() -> TestResult {
        use crate::entity::ai::brain::sensing::{Sensor, nearest_items::NearestItemSensor};
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::ChunkData;

        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let piglin = spawn_piglin(&world, 0.5)?;
        let attacker = spawn_piglin(&world, 9.5)?;

        let porkchop = Arc::new(ItemEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(2.5, 64.0, 0.5),
                &EntityType::ITEM,
            ),
            ItemStack::new(1, &Item::COOKED_PORKCHOP),
        ));
        let gold_ingot = Arc::new(ItemEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(5.5, 64.0, 0.5),
                &EntityType::ITEM,
            ),
            ItemStack::new(1, &Item::GOLD_INGOT),
        ));
        world.spawn_entity(porkchop);
        world.spawn_entity(gold_ingot.clone());

        let (locked_try_lock_failed, picked_over_porkchop, ignored_while_fighting) =
            piglin.mob_entity.with_brain(piglin.as_ref(), |brain| {
                brain.set_with_expiry(types::ATE_RECENTLY, true, 200);
                // Confirm the brain mutex is locked here, matching `Brain::tick_sensors`.
                let try_lock_failed = !piglin
                    .mob_entity
                    .brain_has_memory_value(types::ATE_RECENTLY.id());

                let mut sensor = NearestItemSensor;
                sensor.do_tick(&mut BrainTick {
                    state: brain,
                    world: &world,
                    mob: piglin.as_ref(),
                    time: 0,
                });
                let picked_id = brain
                    .get(types::NEAREST_VISIBLE_WANTED_ITEM)
                    .map(|item| item.get_entity().entity_id);

                brain.set(types::ADMIRING_DISABLED, true);
                brain.set(types::ATTACK_TARGET, attacker);
                sensor.do_tick(&mut BrainTick {
                    state: brain,
                    world: &world,
                    mob: piglin.as_ref(),
                    time: 1,
                });
                let fighting_pick = brain.get(types::NEAREST_VISIBLE_WANTED_ITEM).cloned();
                (try_lock_failed, picked_id, fighting_pick)
            });

        world.level.shutdown().await;

        assert!(locked_try_lock_failed);
        assert_eq!(
            picked_over_porkchop,
            Some(gold_ingot.get_entity().entity_id)
        );
        assert!(ignored_while_fighting.is_none());
        Ok(())
    }

    fn place_guarded_containers(world: &Arc<World>) -> [BlockPos; 4] {
        use crate::block::entities::{
            BlockEntity, barrel::BarrelBlockEntity, chest::ChestBlockEntity,
            shulker_box::ShulkerBoxBlockEntity,
        };
        use pumpkin_data::Block;
        use pumpkin_nbt::compound::NbtCompound;
        use pumpkin_world::world::BlockFlags;

        let barrel_pos = BlockPos::new(0, 64, 0);
        let ender_pos = BlockPos::new(1, 64, 0);
        let shulker_pos = BlockPos::new(2, 64, 0);
        let chest_pos = BlockPos::new(3, 64, 0);
        world.set_block_state(
            &barrel_pos,
            Block::BARREL.default_state.id,
            BlockFlags::empty(),
        );
        world.add_block_entity(Arc::new(BarrelBlockEntity::from_nbt(
            &NbtCompound::new(),
            barrel_pos,
        )));
        world.set_block_state(
            &ender_pos,
            Block::ENDER_CHEST.default_state.id,
            BlockFlags::empty(),
        );
        world.set_block_state(
            &shulker_pos,
            Block::SHULKER_BOX.default_state.id,
            BlockFlags::empty(),
        );
        world.add_block_entity(Arc::new(ShulkerBoxBlockEntity::from_nbt(
            &NbtCompound::new(),
            shulker_pos,
        )));
        world.set_block_state(
            &chest_pos,
            Block::CHEST.default_state.id,
            BlockFlags::empty(),
        );
        world.add_block_entity(Arc::new(ChestBlockEntity::from_nbt(
            &NbtCompound::new(),
            chest_pos,
        )));
        [barrel_pos, ender_pos, shulker_pos, chest_pos]
    }

    struct GuardedContainerCase {
        behavior: &'static dyn crate::block::BlockBehaviour,
        block: &'static pumpkin_data::Block,
        pos: BlockPos,
        stat: pumpkin_data::statistic::CustomStatistic,
        label: &'static str,
    }

    fn guarded_container_cases(positions: [BlockPos; 4]) -> [GuardedContainerCase; 4] {
        use crate::block::{
            BlockBehaviour,
            blocks::{
                barrel::BarrelBlock, chests::ChestBlock, ender_chest::EnderChestBlock,
                shulker_box::ShulkerBoxBlock,
            },
        };
        use pumpkin_data::{Block, statistic::CustomStatistic};

        let [barrel_pos, ender_pos, shulker_pos, chest_pos] = positions;
        [
            GuardedContainerCase {
                behavior: &BarrelBlock as &dyn BlockBehaviour,
                block: &Block::BARREL,
                pos: barrel_pos,
                stat: CustomStatistic::OpenBarrel,
                label: "barrel",
            },
            GuardedContainerCase {
                behavior: &EnderChestBlock as &dyn BlockBehaviour,
                block: &Block::ENDER_CHEST,
                pos: ender_pos,
                stat: CustomStatistic::OpenEnderchest,
                label: "ender chest",
            },
            GuardedContainerCase {
                behavior: &ShulkerBoxBlock as &dyn BlockBehaviour,
                block: &Block::SHULKER_BOX,
                pos: shulker_pos,
                stat: CustomStatistic::OpenShulkerBox,
                label: "shulker box",
            },
            GuardedContainerCase {
                behavior: &ChestBlock as &dyn BlockBehaviour,
                block: &Block::CHEST,
                pos: chest_pos,
                stat: CustomStatistic::OpenChest,
                label: "chest",
            },
        ]
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_inventory_open_does_not_award_stat_or_anger_piglins() -> TestResult {
        use crate::block::{BlockBehaviour, BlockHitResult, NormalUseArgs};
        use pumpkin_data::{Block, BlockDirection};
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::ChunkData;
        use std::sync::atomic::{AtomicBool, Ordering};

        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::THE_NETHER);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let piglin = spawn_piglin(&world, 1.5)?;
        let (player, _stream) = java_sound_recipient(&srv, &world, "ContainerOpener")?;
        player.get_entity().pos.store(Vector3::new(0.5, 64.0, 0.5));
        player.get_entity().refresh_dimensions();
        let player_base: Arc<dyn EntityBase> = player.clone();
        piglin.mob_entity.with_brain(piglin.as_ref(), |brain| {
            brain.set(
                types::NEAREST_VISIBLE_LIVING_ENTITIES,
                NearestVisibleLivingEntities::new(vec![player_base]),
            );
        });
        PiglinAi::update_activity(&piglin);

        let containers = guarded_container_cases(place_guarded_containers(&world));

        let cancel = Arc::new(AtomicBool::new(true));
        srv.plugin_manager.register_blocking(
            Arc::new(CancelInventoryOpen {
                cancel: Arc::clone(&cancel),
            }),
            EventPriority::Highest,
            None,
        );

        let cursor = Vector3::new(0.5, 0.5, 1.0);
        let hit = BlockHitResult {
            face: &BlockDirection::South,
            cursor_pos: &cursor,
        };
        let use_block = |behavior: &dyn BlockBehaviour, block: &'static Block, pos: &BlockPos| {
            behavior.normal_use(NormalUseArgs {
                server: &srv,
                world: &world,
                block,
                position: pos,
                player: &player,
                hit: &hit,
            });
        };

        for case in &containers {
            use_block(case.behavior, case.block, &case.pos);
            assert_eq!(
                player.get_custom_stat(case.stat),
                0,
                "{} cancelled stat",
                case.label
            );
        }
        assert!(
            piglin
                .mob_entity
                .with_brain(piglin.as_ref(), |b| b.get(types::ANGRY_AT).is_none())
        );

        cancel.store(false, Ordering::Relaxed);
        let player_uuid = Some(player.get_entity().entity_uuid);
        for case in &containers {
            piglin.mob_entity.with_brain(piglin.as_ref(), |b| {
                b.erase(types::ANGRY_AT.id());
            });
            PiglinAi::update_activity(&piglin);
            use_block(case.behavior, case.block, &case.pos);
            assert_eq!(player.get_custom_stat(case.stat), 1, "{} stat", case.label);
            assert_eq!(
                piglin
                    .mob_entity
                    .with_brain(piglin.as_ref(), |b| b.get(types::ANGRY_AT).copied()),
                player_uuid,
                "{} anger",
                case.label
            );
        }

        srv.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ineligible_anger_target_and_late_safe_armor_do_not_block_or_aggro() -> TestResult {
        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::THE_NETHER);
        let piglin = spawn_piglin(&world, 0.5)?;
        let (creative_a, _s1) = java_sound_recipient(&srv, &world, "CreativeA")?;
        let (survival_b, _s2) = java_sound_recipient(&srv, &world, "SurvivalB")?;
        creative_a
            .get_entity()
            .pos
            .store(Vector3::new(1.0, 64.0, 0.5));
        creative_a.get_entity().refresh_dimensions();
        assert!(creative_a.set_gamemode(GameMode::Creative));
        survival_b
            .get_entity()
            .pos
            .store(Vector3::new(5.0, 64.0, 0.5));
        survival_b.get_entity().refresh_dimensions();
        let creative_base: Arc<dyn EntityBase> = creative_a.clone();
        let survival_base: Arc<dyn EntityBase> = survival_b.clone();

        let angry_after = piglin.mob_entity.with_brain(piglin.as_ref(), |brain| {
            brain.set_with_expiry(types::ANGRY_AT, creative_a.get_entity().entity_uuid, 600);
            PiglinAi::set_anger_target_if_closer_than_current(
                piglin.as_ref(),
                brain,
                &world,
                &survival_base,
            );
            brain.get(types::ANGRY_AT).copied()
        });
        assert_eq!(angry_after, Some(survival_b.get_entity().entity_uuid));

        // Putting on gold armor between sensor scans cancels unprovoked target selection,
        // while explicit ANGRY_AT still retargets the wearer.
        survival_b
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .put(&EquipmentSlot::FEET, ItemStack::new(1, &Item::GOLDEN_BOOTS));
        let (unprovoked, provoked) = piglin.mob_entity.with_brain(piglin.as_ref(), |brain| {
            brain.erase(types::ANGRY_AT.id());
            brain.set(
                types::NEAREST_TARGETABLE_PLAYER_NOT_WEARING_GOLD,
                Arc::clone(&survival_b),
            );
            brain.set(
                types::NEAREST_VISIBLE_LIVING_ENTITIES,
                NearestVisibleLivingEntities::new(vec![creative_base, Arc::clone(&survival_base)]),
            );
            let tick = BrainTick {
                state: brain,
                world: &world,
                mob: piglin.as_ref(),
                time: 0,
            };
            let unprovoked = PiglinAi::find_nearest_valid_attack_target(&tick);
            tick.state
                .set_with_expiry(types::ANGRY_AT, survival_b.get_entity().entity_uuid, 600);
            let provoked = PiglinAi::find_nearest_valid_attack_target(&tick);
            (unprovoked.is_some(), provoked.is_some())
        });
        assert!(!unprovoked);
        assert!(provoked);

        srv.shutdown().await;
        Ok(())
    }

    struct TargetOverrideHook {
        redirect_to_id: i32,
        cancel_forgot: Arc<std::sync::atomic::AtomicBool>,
    }

    impl EventRwHandler<crate::plugin::api::events::entity::entity_target::EntityTargetEvent>
        for TargetOverrideHook
    {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut crate::plugin::api::events::entity::entity_target::EntityTargetEvent,
        ) -> BoxFuture<'a, ()> {
            use crate::plugin::api::events::entity::entity_target::TargetReason;
            Box::pin(async move {
                if event.reason == TargetReason::ForgotTarget {
                    if self
                        .cancel_forgot
                        .load(std::sync::atomic::Ordering::Relaxed)
                    {
                        event.cancelled = true;
                    }
                } else if event.target_id.is_some() {
                    event.target_id = Some(self.redirect_to_id);
                }
            })
        }
    }

    fn stored_target_id(piglin: &PiglinEntity) -> Option<i32> {
        piglin
            .mob_entity
            .stored_target()
            .map(|t| t.get_entity().entity_id)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn plugin_target_override_and_cancelled_zombified_clear_survive_fight_ticks() -> TestResult
    {
        use crate::entity::mob::{hoglin::HoglinEntity, zoglin::ZoglinEntity};

        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::THE_NETHER);
        let piglin = spawn_piglin(&world, 0.5)?;
        let (player, _stream) = java_sound_recipient(&srv, &world, "RedirectPlayer")?;
        player.get_entity().pos.store(Vector3::new(3.5, 64.0, 0.5));
        player.get_entity().refresh_dimensions();
        let hoglin = HoglinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4.5, 64.0, 0.5),
            &EntityType::HOGLIN,
        ));
        assert!(world.spawn_entity(hoglin.clone()));
        let hoglin_id = hoglin.get_entity().entity_id;
        let player_base: Arc<dyn EntityBase> = player.clone();
        let hoglin_base: Arc<dyn EntityBase> = hoglin.clone();

        let cancel_forgot = Arc::new(std::sync::atomic::AtomicBool::new(true));
        srv.plugin_manager.register_blocking(
            Arc::new(TargetOverrideHook {
                redirect_to_id: hoglin_id,
                cancel_forgot: Arc::clone(&cancel_forgot),
            }),
            EventPriority::Highest,
            None,
        );

        piglin.mob_entity.with_brain(piglin.as_ref(), |brain| {
            brain.set(
                types::NEAREST_TARGETABLE_PLAYER_NOT_WEARING_GOLD,
                Arc::clone(&player),
            );
            brain.set(
                types::NEAREST_VISIBLE_LIVING_ENTITIES,
                NearestVisibleLivingEntities::new(vec![player_base, hoglin_base]),
            );
        });
        PiglinAi::update_activity(&piglin);
        piglin.mob_entity.tick_brain(piglin.as_ref());
        PiglinAi::update_activity(&piglin);
        assert_eq!(stored_target_id(&piglin), Some(hoglin_id));

        // Next Fight tick keeps the plugin-redirected target even though the unarmored player
        // remains the AI selector's top choice.
        piglin.mob_entity.tick_brain(piglin.as_ref());
        assert_eq!(stored_target_id(&piglin), Some(hoglin_id));

        // Approaching zombified mob proposes ForgotTarget, which stays kept while cancelled.
        let zombified_base: Arc<dyn EntityBase> = ZoglinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(1.5, 64.0, 0.5),
            &EntityType::ZOMBIFIED_PIGLIN,
        ));
        assert!(world.spawn_entity(zombified_base.clone()));
        piglin.mob_entity.with_brain(piglin.as_ref(), |brain| {
            // The piglin sensor can refresh the zombified memory on either fight tick.
            brain.set(
                types::NEAREST_VISIBLE_LIVING_ENTITIES,
                NearestVisibleLivingEntities::new(vec![zombified_base.clone(), player, hoglin]),
            );
            brain.set(types::NEAREST_VISIBLE_ZOMBIFIED, zombified_base);
        });
        piglin.mob_entity.tick_brain(piglin.as_ref());
        assert_eq!(stored_target_id(&piglin), Some(hoglin_id));

        cancel_forgot.store(false, std::sync::atomic::Ordering::Relaxed);
        piglin.mob_entity.tick_brain(piglin.as_ref());
        assert!(stored_target_id(&piglin).is_none());

        srv.shutdown().await;
        Ok(())
    }

    struct MountCounter(Arc<std::sync::atomic::AtomicUsize>);

    impl EventRwHandler<crate::plugin::api::events::entity::entity_mount::EntityMountEvent>
        for MountCounter
    {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            _event: &'a mut crate::plugin::api::events::entity::entity_mount::EntityMountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            })
        }
    }

    struct ReplaceBeforeCommit {
        world: Arc<World>,
        cleared_early: Arc<std::sync::atomic::AtomicBool>,
    }

    impl EventRwHandler<crate::plugin::api::events::block::block_break::BlockBreakEvent>
        for ReplaceBeforeCommit
    {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut crate::plugin::api::events::block::block_break::BlockBreakEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.world.set_block_state(
                    &event.block_position,
                    pumpkin_data::Block::AIR.default_state.id,
                    pumpkin_world::world::BlockFlags::empty(),
                );
                self.cleared_early
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hurt_baby_piglin_skips_mount_events() -> TestResult {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::THE_NETHER);
        let mount_events = Arc::new(AtomicUsize::new(0));
        srv.plugin_manager.register_blocking(
            Arc::new(MountCounter(Arc::clone(&mount_events))),
            EventPriority::Highest,
            None,
        );

        let baby_piglin = spawn_piglin(&world, 0.5)?;
        baby_piglin.set_baby(true);
        let ride_target = crate::entity::r#type::from_type(
            &EntityType::HOGLIN,
            Vector3::new(0.7, 64.0, 0.5),
            &world,
            uuid::Uuid::new_v4(),
        );
        if let Some(hoglin) = ride_target.get_mob().and_then(|m| m.as_hoglin()) {
            crate::entity::ageable::AgeableMob::set_baby(hoglin, true);
        }
        world.spawn_entity(ride_target.clone());
        baby_piglin.mob_entity.living_entity.damage(
            baby_piglin.as_ref(),
            1.0,
            pumpkin_data::damage::DamageType::GENERIC,
        );
        baby_piglin
            .mob_entity
            .with_brain(baby_piglin.as_ref(), |brain| {
                brain.set_with_expiry(
                    types::HURT_BY,
                    crate::entity::ai::brain::memory::value::DamageSourceMemory {
                        damage_type: pumpkin_data::damage::DamageType::GENERIC,
                        attacker: None,
                    },
                    100,
                );
                brain.set(types::RIDE_TARGET, ride_target.clone());
            });
        PiglinAi::update_activity(&baby_piglin);
        baby_piglin.mob_entity.tick_brain(baby_piglin.as_ref());

        assert_eq!(mount_events.load(Ordering::Relaxed), 0);
        assert!(!baby_piglin.get_entity().has_vehicle());
        assert!(
            baby_piglin
                .mob_entity
                .with_brain(baby_piglin.as_ref(), |b| !b
                    .has_memory_value(types::RIDE_TARGET.id()))
        );

        srv.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stale_concurrent_break_keeps_piglins_calm() -> TestResult {
        use std::sync::atomic::{AtomicBool, Ordering};

        use pumpkin_data::Block;
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::THE_NETHER);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let cleared_early = Arc::new(AtomicBool::new(false));
        srv.plugin_manager.register_blocking(
            Arc::new(ReplaceBeforeCommit {
                world: Arc::clone(&world),
                cleared_early: Arc::clone(&cleared_early),
            }),
            EventPriority::Highest,
            None,
        );

        let idle_piglin = spawn_piglin(&world, 2.5)?;
        PiglinAi::update_activity(&idle_piglin);
        let (player, _stream) = java_sound_recipient(&srv, &world, "RaceBreaker")?;
        player
            .permission_lvl
            .store(pumpkin_util::permission::PermissionLvl::Four);
        player.get_entity().pos.store(Vector3::new(2.5, 64.0, 2.5));
        let gold_pos = BlockPos::new(1, 64, 1);
        world.set_block_state(
            &gold_pos,
            Block::GOLD_BLOCK.default_state.id,
            BlockFlags::empty(),
        );
        world.break_block(&gold_pos, Some(&player), BlockFlags::SKIP_DROPS);

        assert!(cleared_early.load(Ordering::Relaxed));
        assert!(
            idle_piglin
                .mob_entity
                .with_brain(idle_piglin.as_ref(), |b| b.get(types::ANGRY_AT).is_none())
        );

        srv.shutdown().await;
        Ok(())
    }

    #[test]
    fn celebration_dance_uses_world_game_time_seed() {
        let mut saw_dance = false;
        let mut saw_no_dance = false;
        for tick in (0..30_000).step_by(500) {
            let first = PiglinAi::wants_to_dance(tick, &EntityType::HOGLIN);
            let second = PiglinAi::wants_to_dance(tick, &EntityType::HOGLIN);
            assert_eq!(first, second);
            assert!(!PiglinAi::wants_to_dance(tick, &EntityType::PLAYER));
            saw_dance |= first;
            saw_no_dance |= !first;
        }
        assert!(saw_dance && saw_no_dance);
    }
}
