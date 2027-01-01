mod goals;

use std::sync::{
    Arc, Weak,
    atomic::{AtomicI32, AtomicU8, Ordering},
};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::chunk::Biome;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{
    ConsumableImpl, ConsumeEffect, DataComponentImpl, EquipmentSlot, FoodImpl, FoxVariantImpl,
};
use pumpkin_data::entity::{EntityStatus, EntityType};
pub use pumpkin_data::entity_variant::FoxVariant;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::world::WorldEvent;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;
use uuid::Uuid;

use crate::entity::ai::behavior::fleeing::{self, Flee};
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::control::{Control, MoveControlTrait, move_control::MoveControl};
use crate::entity::ai::goal::active_target::ActiveTargetGoal;
use crate::entity::ai::goal::avoid_entity::not_creative_or_spectator;
use crate::entity::ai::goal::climb_on_top_of_powder_snow::ClimbOnTopOfPowderSnowGoal;
use crate::entity::ai::goal::leap_at_target::LeapAtTargetGoal;
use crate::entity::ai::pathfinder::node::PathType;
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::item::ItemEntity;
use crate::entity::living::LivingEntity;
use crate::entity::mob::equipment::RegionalDifficulty;
use crate::entity::mob::neutral::find_by_uuid;
use crate::entity::mob::spawn::SpawnGroupData;
use crate::entity::passive::tamable::is_untamed;
use crate::entity::{
    Entity, EntityBase,
    ageable::{AgeableData, AgeableMob, BABY_START_AGE},
    ai::goal::{
        escape_danger::EscapeDangerGoal, follow_parent::FollowParentGoal,
        look_at_entity::LookAtEntityGoal, wander_around::WanderAroundGoal,
    },
    mob::{Mob, MobEntity},
    passive::animal::Animal,
    player::Player,
};
use crate::world::World;
use goals::{
    DefendTrustedTargetGoal, FaceplantGoal, FoxBreedGoal, FoxEatBerriesGoal, FoxFloatGoal, FoxGoal,
    FoxSearchForItemsGoal, FoxStrollThroughVillageGoal, PerchAndSearchGoal, PounceGoal,
    SeekShelterGoal, SleepGoal, StalkPreyGoal, melee_attack,
};

const FOX_FLEES: &[Flee] = &[
    Flee::new(4, TargetMatch::Type(&EntityType::PLAYER), 16.0, 1.6, 1.4)
        .when(is_not_defending)
        .matching(is_untrusted_player),
    Flee::new(4, TargetMatch::Type(&EntityType::WOLF), 8.0, 1.6, 1.4)
        .when(is_not_defending)
        .matching(is_untamed_wolf),
    Flee::new(4, TargetMatch::Type(&EntityType::POLAR_BEAR), 8.0, 1.6, 1.4).when(is_not_defending),
];

/// Vanilla `landTargetGoal`, `turtleEggTargetGoal` and `fishTargetGoal`.
const fn land_prey(priority: u8) -> Hunt {
    Hunt::new(
        priority,
        TargetMatch::AnyOf(&[&EntityType::CHICKEN, &EntityType::RABBIT]),
        false,
    )
}

const fn fish_prey(priority: u8) -> Hunt {
    Hunt::new(priority, TargetMatch::FISH, false).every(20)
}

/// Red foxes hunt on land first, snow foxes fish first.
const RED_FOX_HUNTS: &[Hunt] = &[land_prey(4), hunting::baby_turtles(4, false), fish_prey(6)];
const SNOW_FOX_HUNTS: &[Hunt] = &[fish_prey(4), land_prey(6), hunting::baby_turtles(6, false)];

/// Vanilla `MAX_CROUCH_AMOUNT`: a full crouch, ready to pounce.
const MAX_CROUCH_AMOUNT: f32 = 5.0;
/// Vanilla `MIN_TICKS_BEFORE_EAT`.
const MIN_TICKS_BEFORE_EAT: i32 = 600;
const EAT_SOUND_START_TICKS: i32 = 560;
const SPIT_ITEM_PICKUP_DELAY: u8 = 40;

fn as_fox(mob: &dyn Mob) -> Option<&FoxEntity> {
    mob.cast_any().downcast_ref::<FoxEntity>()
}

fn is_not_defending(mob: &dyn Mob) -> bool {
    as_fox(mob).is_some_and(|fox| !fox.is_defending())
}

/// Sneaking players and the ones the fox trusts are left alone.
fn is_untrusted_player(mob: &dyn Mob, candidate: &dyn EntityBase) -> bool {
    let entity = candidate.get_entity();
    not_creative_or_spectator(mob, candidate)
        && !entity.is_sneaking()
        && as_fox(mob).is_some_and(|fox| !fox.trusts(entity.entity_uuid))
}

fn is_untamed_wolf(_mob: &dyn Mob, candidate: &dyn EntityBase) -> bool {
    candidate.get_mob().is_some_and(is_untamed)
}

fn variant_from_name(name: &str) -> FoxVariant {
    FoxVariant::from_name(name.strip_prefix("minecraft:").unwrap_or(name))
        .unwrap_or(FoxVariant::DEFAULT)
}

fn is_snow_fox_biome(biome: &Biome) -> bool {
    let bare = biome
        .registry_id
        .strip_prefix("minecraft:")
        .unwrap_or(biome.registry_id);
    tag::WorldgenBiome::MINECRAFT_SPAWNS_SNOW_FOXES
        .values()
        .contains(bare)
}

/// Vanilla `FoxMoveControl`: moves only while the fox is not sleeping, sitting, or faceplanted.
#[derive(Default)]
struct FoxMoveControl {
    inner: MoveControl,
}

impl Control for FoxMoveControl {}

impl MoveControlTrait for FoxMoveControl {
    fn tick(&mut self, mob: &dyn Mob) {
        if as_fox(mob).is_none_or(FoxEntity::can_move) {
            self.inner.tick(mob);
        }
    }

    fn set_wanted_position(&mut self, x: f64, y: f64, z: f64, speed_modifier: f64) {
        self.inner.set_wanted_position(x, y, z, speed_modifier);
    }

    fn strafe(&mut self, forwards: f32, right: f32) {
        self.inner.strafe(forwards, right);
    }

    fn has_wanted(&self) -> bool {
        self.inner.has_wanted()
    }

    fn get_speed_modifier(&self) -> f64 {
        self.inner.get_speed_modifier()
    }

    fn get_wanted_position(&self) -> pumpkin_util::math::vector3::Vector3<f64> {
        MoveControlTrait::get_wanted_position(&self.inner)
    }
}

/// Represents a Fox, a passive/neutral mob.
///
/// Wiki: <https://minecraft.wiki/w/Fox>
pub struct FoxEntity {
    pub mob_entity: MobEntity,
    pub ageable_data: AgeableData,
    pub variant: AtomicI32,
    pub flags: AtomicU8,
    /// Vanilla's two trust slots.
    pub trusted: AtomicCell<[Option<Uuid>; 2]>,
    /// Server-side crouch progress, the pounce waits for a full crouch.
    crouch_amount: AtomicCell<f32>,
    /// Server ticks elapsed since starting to hold the current edible mouth item.
    ticks_since_eaten: AtomicI32,
}

impl FoxEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_entity = MobEntity::new(entity);
        {
            let mut navigator = mob_entity
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            navigator.set_can_float(true);
            navigator.set_required_path_length(32.0);
            navigator.set_pathfinding_malus(PathType::DangerOther, 0.0);
            navigator.set_pathfinding_malus(PathType::DamageOther, 0.0);
        };
        *mob_entity
            .move_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Box::new(FoxMoveControl::default());
        mob_entity.set_can_pick_up_loot(true);

        let fox = Self {
            mob_entity,
            ageable_data: AgeableData::default(),
            variant: AtomicI32::new(FoxVariant::DEFAULT.id()),
            flags: AtomicU8::new(0),
            trusted: AtomicCell::new([None; 2]),
            crouch_amount: AtomicCell::new(0.0),
            ticks_since_eaten: AtomicI32::new(0),
        };
        let mob_arc = Arc::new(fox);
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;
            let not_defending: fn(&Self) -> bool = |fox| !fox.is_defending();

            goal_selector.add_goal(0, Box::new(FoxFloatGoal));
            goal_selector.add_goal(0, Box::new(ClimbOnTopOfPowderSnowGoal));
            goal_selector.add_goal(1, Box::new(FaceplantGoal::default()));
            goal_selector.add_goal(2, EscapeDangerGoal::new(2.2).when(is_not_defending));
            goal_selector.add_goal(3, Box::new(FoxBreedGoal::new(1.0)));
            fleeing::apply(goal_selector, FOX_FLEES);
            goal_selector.add_goal(5, Box::new(StalkPreyGoal));
            goal_selector.add_goal(6, Box::new(PounceGoal));
            goal_selector.add_goal(6, Box::new(SeekShelterGoal::new(1.25)));
            goal_selector.add_goal(7, Box::new(melee_attack(1.2)));
            goal_selector.add_goal(7, Box::new(SleepGoal::new()));
            goal_selector.add_goal(
                8,
                Box::new(
                    FoxGoal::new(FollowParentGoal::new(1.25))
                        .gated(not_defending)
                        .on_start(Self::clear_states),
                ),
            );
            goal_selector.add_goal(9, Box::new(FoxStrollThroughVillageGoal::new(32, 200)));
            goal_selector.add_goal(10, Box::new(FoxEatBerriesGoal::new(1.2, 12, 1)));
            goal_selector.add_goal(10, Box::new(LeapAtTargetGoal::new(0.4)));
            goal_selector.add_goal(11, Box::new(WanderAroundGoal::water_avoiding(1.0)));
            goal_selector.add_goal(11, Box::new(FoxSearchForItemsGoal));
            goal_selector.add_goal(
                12,
                Box::new(
                    FoxGoal::new(*LookAtEntityGoal::with_default(
                        mob_weak,
                        &EntityType::PLAYER,
                        24.0,
                    ))
                    .gated(|fox| !fox.is_faceplanted() && !fox.is_interested()),
                ),
            );
            goal_selector.add_goal(13, Box::new(PerchAndSearchGoal::default()));

            mob_arc
                .mob_entity
                .target_selector
                .add_goal(3, Box::new(DefendTrustedTargetGoal::new()));
        };

        mob_arc
    }

    #[must_use]
    pub fn get_variant(&self) -> FoxVariant {
        FoxVariant::by_id(self.variant.load(Ordering::Relaxed))
    }

    pub fn set_variant(&self, variant: FoxVariant) {
        self.variant.store(variant.id(), Ordering::Relaxed);
        let entity = self.get_entity();
        entity.set_synced_data(
            pumpkin_data::tracked_data::fox::TYPE_ID,
            VarInt(variant.id()),
        );
    }

    fn get_flag(&self, flag: u8) -> bool {
        (self.flags.load(Ordering::Relaxed) & flag) != 0
    }

    fn set_flag(&self, flag: u8, value: bool) {
        let current = self.flags.load(Ordering::Relaxed);
        let new_flags = if value {
            current | flag
        } else {
            current & !flag
        };
        self.flags.store(new_flags, Ordering::Relaxed);
        let entity = self.get_entity();
        entity.set_synced_data(pumpkin_data::tracked_data::fox::FLAGS_ID, new_flags);
    }

    #[must_use]
    pub fn is_sitting(&self) -> bool {
        self.get_flag(1)
    }

    pub fn set_sitting(&self, val: bool) {
        self.set_flag(1, val);
    }

    #[must_use]
    pub fn is_crouching(&self) -> bool {
        self.get_flag(4)
    }

    pub fn set_crouching(&self, val: bool) {
        self.set_flag(4, val);
    }

    #[must_use]
    pub fn is_interested(&self) -> bool {
        self.get_flag(8)
    }

    pub fn set_interested(&self, val: bool) {
        self.set_flag(8, val);
    }

    #[must_use]
    pub fn is_pouncing(&self) -> bool {
        self.get_flag(16)
    }

    pub fn set_pouncing(&self, val: bool) {
        self.set_flag(16, val);
    }

    #[must_use]
    pub fn is_sleeping(&self) -> bool {
        self.get_flag(32)
    }

    pub fn set_sleeping(&self, val: bool) {
        self.set_flag(32, val);
    }

    #[must_use]
    pub fn is_faceplanted(&self) -> bool {
        self.get_flag(64)
    }

    pub fn set_faceplanted(&self, val: bool) {
        self.set_flag(64, val);
    }

    #[must_use]
    pub fn is_defending(&self) -> bool {
        self.get_flag(128)
    }

    pub fn set_defending(&self, val: bool) {
        self.set_flag(128, val);
    }

    fn sync_trusted(&self) {
        let trusted = self.trusted.load();
        let entity = self.get_entity();
        entity.set_synced_data(
            pumpkin_data::tracked_data::fox::DATA_TRUSTED_ID_0,
            trusted[0],
        );
        entity.set_synced_data(
            pumpkin_data::tracked_data::fox::DATA_TRUSTED_ID_1,
            trusted[1],
        );
    }

    fn clear_trusted(&self) {
        self.trusted.store([None; 2]);
        self.sync_trusted();
    }

    /// With both slots taken the second is replaced.
    pub fn add_trusted(&self, uuid: Uuid) {
        let trusted = match self.trusted.load() {
            [Some(first), _] => [Some(first), Some(uuid)],
            [None, _] => [Some(uuid), None],
        };
        self.trusted.store(trusted);
        self.sync_trusted();
    }

    #[must_use]
    pub fn trusts(&self, uuid: Uuid) -> bool {
        self.trusted.load().contains(&Some(uuid))
    }

    #[must_use]
    pub fn can_move(&self) -> bool {
        !self.is_sleeping() && !self.is_sitting() && !self.is_faceplanted()
    }

    #[must_use]
    pub fn is_fully_crouched(&self) -> bool {
        self.crouch_amount.load() == MAX_CROUCH_AMOUNT
    }

    /// Vanilla `setTargetGoals`, run on spawn and load: the hunts in the variant's order.
    fn set_target_goals(&self) {
        let targets = &self.mob_entity.target_selector;
        targets.remove_goal::<ActiveTargetGoal>(self);
        let hunts = match self.get_variant() {
            FoxVariant::Red => RED_FOX_HUNTS,
            FoxVariant::Snow => SNOW_FOX_HUNTS,
        };
        hunting::apply(targets, &self.mob_entity, hunts);
    }

    /// Vanilla `Fox.tick` after the AI step.
    fn tick_states(&self) {
        let entity = self.get_entity();
        let world = entity.world.load();
        if !self.mob_entity.is_no_ai() {
            let in_water = entity.touching_water.load(Ordering::Relaxed);
            if self.is_sleeping()
                && (in_water || self.mob_entity.get_target().is_some() || is_thundering(&world))
            {
                self.set_sleeping(false);
            }
            if self.is_sitting() && (in_water || self.is_sleeping()) {
                self.set_sitting(false);
            }
            if self.is_faceplanted() && rand::random::<f32>() < 0.2 {
                let pos = entity.block_pos.load();
                let state = world.get_block_state_id(&pos);
                world.sync_world_event(
                    if entity.is_silent() {
                        WorldEvent::ParticlesDestroyBlock
                    } else {
                        WorldEvent::ParticlesAndSoundDestroyBlock
                    },
                    pos,
                    i32::from(state.as_u16()),
                );
            }
        }
        let crouch = if self.is_crouching() {
            (self.crouch_amount.load() + 0.2).min(MAX_CROUCH_AMOUNT)
        } else {
            0.0
        };
        self.crouch_amount.store(crouch);
    }

    pub fn clear_states(&self) {
        self.set_interested(false);
        self.set_crouching(false);
        self.set_sitting(false);
        self.set_sleeping(false);
        self.set_defending(false);
        self.set_faceplanted(false);
    }

    fn main_hand_item(&self) -> ItemStack {
        self.mob_entity
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&EquipmentSlot::MAIN_HAND)
    }

    #[must_use]
    pub fn is_consumable_food(stack: &ItemStack) -> bool {
        stack.get_data_component::<FoodImpl>().is_some()
            && stack.get_data_component::<ConsumableImpl>().is_some()
    }

    fn can_eat(&self, stack: &ItemStack) -> bool {
        Self::is_consumable_food(stack)
            && self.mob_entity.get_target().is_none()
            && self.get_entity().on_ground.load(Ordering::Relaxed)
            && !self.is_sleeping()
    }

    fn spit_out_item(&self, stack: ItemStack) {
        if stack.is_empty() {
            return;
        }
        let entity = self.get_entity();
        let world = entity.world.load_full();
        let pos = entity.pos.load();
        let look =
            Vector3::rotation_vector(f64::from(entity.pitch.load()), f64::from(entity.yaw.load()));
        let spawn_pos = Vector3::new(pos.x + look.x, pos.y + 1.0, pos.z + look.z);
        let item = Entity::new(world.clone(), spawn_pos, &EntityType::ITEM);
        if !world.fire_item_spawn_event(&item, &stack) {
            return;
        }
        let thrown_item = Arc::new(ItemEntity::new(item, stack));
        thrown_item.set_pickup_delay(SPIT_ITEM_PICKUP_DELAY);
        thrown_item.set_thrower(entity.entity_uuid);
        self.play_entity_sound(Sound::EntityFoxSpit, 1.0, 1.0);
        world.spawn_entity(thrown_item);
    }

    fn drop_item_stack(&self, stack: ItemStack) {
        if stack.is_empty() {
            return;
        }
        let entity = self.get_entity();
        let world = entity.world.load_full();
        let item = Entity::new(world.clone(), entity.pos.load(), &EntityType::ITEM);
        if !world.fire_item_spawn_event(&item, &stack) {
            return;
        }
        let dropped_item = ItemEntity::new(item, stack);
        dropped_item.set_pickup_delay(0);
        world.spawn_entity(Arc::new(dropped_item));
    }
}

impl AgeableMob for FoxEntity {
    fn get_ageable_data(&self) -> &AgeableData {
        &self.ageable_data
    }
}

impl Animal for FoxEntity {
    fn play_eating_sound(&self) {
        self.play_entity_sound(Sound::EntityFoxEat, 1.0, 1.0);
    }

    fn is_food(&self, item_stack: &ItemStack) -> bool {
        item_stack.item.has_tag(&tag::Item::MINECRAFT_FOX_FOOD)
    }

    /// Vanilla `Fox.getBreedOffspring`: the cub takes either parent's variant.
    /// No `finalizeSpawn`, so like vanilla its hunts wait for the next load.
    fn get_breed_offspring(&self, partner: &dyn EntityBase) -> Arc<dyn EntityBase> {
        let entity = self.get_entity();
        let baby = Self::new(Entity::new(
            entity.world.load_full(),
            entity.pos.load(),
            &EntityType::FOX,
        ));
        let partner_variant = partner
            .cast_any()
            .downcast_ref::<Self>()
            .map_or_else(|| self.get_variant(), Self::get_variant);
        baby.set_variant(if self.get_random().random::<bool>() {
            self.get_variant()
        } else {
            partner_variant
        });
        baby
    }
}

/// Vanilla `Level.isThundering`.
fn is_thundering(world: &World) -> bool {
    let weather = world
        .weather
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    weather.thunder_level * weather.rain_level > 0.9
}

impl Mob for FoxEntity {
    fn has_global_tick_reach(&self) -> bool {
        if self.ticks_since_eaten.load(Ordering::Relaxed) < MIN_TICKS_BEFORE_EAT {
            return false;
        }
        let mouth = self.main_hand_item();
        self.can_eat(&mouth)
            && mouth
                .get_data_component::<ConsumableImpl>()
                .is_some_and(|consumable| {
                    consumable
                        .effects
                        .iter()
                        .any(|effect| matches!(effect, ConsumeEffect::TeleportRandomly(_)))
                })
    }

    fn audited_spawn_distance(&self) -> f64 {
        2.0
    }

    fn player_tick_range(&self) -> f64 {
        16.0
    }

    fn additional_tick_movement(&self) -> f64 {
        if self.is_fully_crouched() || self.is_pouncing() {
            Vector3::new(0.8, 0.9, 0.8).length()
        } else {
            0.0
        }
    }

    fn tick_links(&self) -> Vec<i32> {
        let world = self.get_entity().world.load();
        let mut links = Vec::new();
        for uuid in self.trusted.load().into_iter().flatten() {
            if let Some(trusted) = find_by_uuid(&world, uuid) {
                links.push(trusted.get_entity().entity_id);
                if let Some(living) = trusted.get_living_entity()
                    && let Some(hurt_by) = living.get_last_hurt_by_mob_id()
                {
                    links.push(hurt_by);
                }
            }
        }
        links
    }

    fn can_dispenser_equip_into_slot(
        &self,
        slot: &pumpkin_data::data_component_impl::EquipmentSlot,
    ) -> bool {
        *slot == pumpkin_data::data_component_impl::EquipmentSlot::MAIN_HAND
            && self.mob_entity.can_pick_up_loot()
    }

    fn can_hold_item(&self, stack: &ItemStack) -> bool {
        let held = self.main_hand_item();
        held.is_empty()
            || (self.ticks_since_eaten.load(Ordering::Relaxed) > 0
                && Self::is_consumable_food(stack)
                && !Self::is_consumable_food(&held))
    }

    fn wants_to_pick_up(
        &self,
        stack: &ItemStack,
        _brain: Option<&crate::entity::ai::brain::BrainState>,
    ) -> bool {
        self.can_hold_item(stack)
    }

    fn pick_up_item(&self, item: &ItemEntity) {
        let planned = {
            let stack = item
                .get_item_stack()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if stack.is_empty() || !self.can_hold_item(&stack) {
                return;
            }
            stack.item_count
        };
        let living = &self.mob_entity.living_entity;
        living.pick_up_from(
            item,
            planned,
            |ground| {
                let taken = ground.split(1);
                let remainder = ground.split(ground.item_count);
                (taken, remainder)
            },
            |(taken, remainder), _| {
                self.mob_entity
                    .set_guaranteed_drop(&EquipmentSlot::MAIN_HAND);
                let previous = self
                    .mob_entity
                    .set_item_slot(&EquipmentSlot::MAIN_HAND, taken.clone());
                self.drop_item_stack(remainder);
                self.spit_out_item(previous);
                living.on_item_pickup(item, &taken);
                self.ticks_since_eaten.store(0, Ordering::Relaxed);
            },
        );
    }

    fn pre_drop_death_loot(&self) {
        let stack = self
            .mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::EMPTY.clone());
        if !stack.is_empty() {
            self.get_entity().spawn_at_location(stack);
        }
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        if self.is_sleeping() {
            return Some(Sound::EntityFoxSleep);
        }
        let entity = self.get_entity();
        let world = entity.world.load();
        if !world.is_bright_outside() && self.get_random().random::<f32>() < 0.1 {
            let area = entity.bounding_box.load().expand(16.0, 16.0, 16.0);
            let has_nearby_player = world
                .get_players_at_box(&area)
                .into_iter()
                .any(|player| !player.is_spectator());
            if !has_nearby_player {
                return Some(Sound::EntityFoxScreech);
            }
        }
        Some(Sound::EntityFoxAmbient)
    }

    fn play_ambient_sound(&self) {
        if self.get_ambient_sound() == Some(Sound::EntityFoxScreech) {
            let living = &self.mob_entity.living_entity;
            living.make_sound(
                Sound::EntityFoxScreech,
                self.sound_source(),
                2.0,
                living.get_pitch(),
            );
        } else if let Some(sound) = self.get_ambient_sound() {
            // `Mob.playAmbientSound` rolls again, so this can be a screech at normal volume.
            self.make_sound(sound);
        }
    }

    fn populate_default_equipment_slots(
        &self,
        _world: &Arc<World>,
        _difficulty: &RegionalDifficulty,
    ) {
        if self.get_random().random::<f32>() < 0.2 {
            let mut rng = self.get_random();
            let odds = rng.random::<f32>();
            let item = if odds < 0.05 {
                &Item::EMERALD
            } else if odds < 0.2 {
                &Item::EGG
            } else if odds < 0.4 {
                if rng.random::<bool>() {
                    &Item::RABBIT_FOOT
                } else {
                    &Item::RABBIT_HIDE
                }
            } else if odds < 0.6 {
                &Item::WHEAT
            } else if odds < 0.8 {
                &Item::LEATHER
            } else {
                &Item::FEATHER
            };
            self.mob_entity
                .set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::new(1, item));
        }
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        _reason: crate::entity::mob::spawn::EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        let (variant, size) = if let Some(SpawnGroupData::Fox { variant, size }) = group_data {
            (variant, size)
        } else {
            let biome = world.get_biome(&self.get_entity().block_pos.load());
            (
                if is_snow_fox_biome(biome) {
                    FoxVariant::Snow
                } else {
                    FoxVariant::Red
                },
                0,
            )
        };
        self.set_variant(variant);
        if size >= 2 {
            self.set_age(BABY_START_AGE);
        }
        self.set_target_goals();
        let difficulty = RegionalDifficulty::at(world, self.get_entity().pos.load());
        self.populate_default_equipment_slots(world, &difficulty);
        self.mob_entity.finalize_spawn_base();
        Some(SpawnGroupData::Fox {
            variant,
            size: size + 1,
        })
    }

    fn finalize_spawn_in_biome(&self, biome: &'static Biome) {
        self.set_variant(if is_snow_fox_biome(biome) {
            FoxVariant::Snow
        } else {
            FoxVariant::Red
        });
        self.set_target_goals();
    }

    fn before_mob_ai_step(&self) {
        let living = &self.mob_entity.living_entity;
        let entity = &living.entity;
        if entity.is_alive()
            && !living.is_dead_or_dying()
            && self.is_effective_ai()
            && !self.mob_entity.is_no_ai()
        {
            let ticks = self.ticks_since_eaten.fetch_add(1, Ordering::Relaxed) + 1;
            let mouth = self.main_hand_item();
            if !mouth.is_empty() && self.can_eat(&mouth) {
                if ticks > MIN_TICKS_BEFORE_EAT {
                    let world = entity.world.load();
                    living.consume_food_and_effects(self, &mouth);
                    if !living.held_item(self).are_equal(&mouth) {
                        return;
                    }
                    let remaining =
                        LivingEntity::apply_use_remainder(&mouth, mouth.clone(), false, |extra| {
                            world.drop_stack(&entity.block_pos.load(), extra);
                        });
                    if remaining.is_empty() {
                        living
                            .entity_equipment
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .put(&EquipmentSlot::MAIN_HAND, remaining.clone());
                        living.sync_equipment_mutation(&EquipmentSlot::MAIN_HAND, remaining);
                    } else {
                        self.mob_entity
                            .set_item_slot(&EquipmentSlot::MAIN_HAND, remaining);
                    }
                    self.ticks_since_eaten.store(0, Ordering::Relaxed);
                } else if ticks > EAT_SOUND_START_TICKS && self.get_random().random::<f32>() < 0.1 {
                    self.play_eating_sound();
                    entity.world.load().send_entity_status(
                        entity,
                        EntityStatus::FoxEat,
                        ActorEventID::None,
                    );
                }
            }

            if (self.is_crouching() || self.is_interested())
                && self.mob_entity.get_target().is_none_or(|target| {
                    !target
                        .get_living_entity()
                        .is_some_and(LivingEntity::is_alive)
                })
            {
                self.set_crouching(false);
                self.set_interested(false);
            }
        }

        if self.is_sleeping() || living.is_dead_or_dying() {
            living.jumping.store(false, Ordering::Relaxed);
            let input = living.movement_input.load();
            living.movement_input.store(Vector3::new(0.0, input.y, 0.0));
        }
    }

    fn mob_ai_step(&self) {
        if self.is_defending() && self.get_random().random::<f32>() < 0.05 {
            self.play_entity_sound(Sound::EntityFoxAggro, 1.0, 1.0);
        }
    }

    fn post_tick(&self) {
        self.tick_states();
    }

    fn apply_mob_target(&self, target: Option<Arc<dyn EntityBase>>) {
        if target.is_none() && self.is_defending() {
            self.set_defending(false);
        }
        self.mob_entity.set_target(target);
    }

    fn ticks_look_control(&self) -> bool {
        !self.is_sleeping()
    }

    fn look_resets_pitch(&self) -> bool {
        !self.is_pouncing()
            && !self.is_crouching()
            && !self.is_interested()
            && !self.is_faceplanted()
    }

    fn as_ageable(&self) -> Option<&dyn AgeableMob> {
        Some(self)
    }

    fn as_animal(&self) -> Option<&dyn Animal> {
        Some(self)
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_string("Type", self.get_variant().name().to_string());
        nbt.put_bool("Sleeping", self.is_sleeping());
        nbt.put_bool("Sitting", self.is_sitting());
        nbt.put_bool("Crouching", self.is_crouching());
        let trusted = self.trusted.load().into_iter().flatten().map(NbtTag::uuid);
        nbt.put_list("Trusted", trusted.collect());
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.clear_trusted();
        for uuid in nbt
            .get_list("Trusted")
            .unwrap_or_default()
            .iter()
            .filter_map(NbtTag::extract_uuid)
        {
            self.add_trusted(uuid);
        }
        self.set_sleeping(nbt.get_bool("Sleeping").unwrap_or(false));
        self.set_variant(
            nbt.get_string("Type")
                .map_or(FoxVariant::DEFAULT, variant_from_name),
        );
        self.set_sitting(nbt.get_bool("Sitting").unwrap_or(false));
        self.set_crouching(nbt.get_bool("Crouching").unwrap_or(false));
        self.set_target_goals();
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn mob_set_variant_name(&self, name: &str) {
        self.set_variant(variant_from_name(name));
    }

    fn mob_apply_implicit_component(&self, component: DataComponent, value: &str) {
        if component == DataComponent::FoxVariant {
            self.mob_set_variant_name(value);
        }
    }

    fn mob_get_component(&self, component: DataComponent) -> Option<Box<dyn DataComponentImpl>> {
        (component == DataComponent::FoxVariant).then(|| {
            Box::new(FoxVariantImpl {
                value: self.get_variant().name().into(),
            }) as Box<dyn DataComponentImpl>
        })
    }

    fn on_bred_by(&self, player: Uuid) {
        self.add_trusted(player);
    }

    fn on_offspring_spawned_from_egg(&self, spawner: &Player, offspring: &dyn Mob) {
        if let Some(fox) = as_fox(offspring) {
            fox.add_trusted(spawner.gameprofile.id);
        }
    }

    fn mob_init_data_tracker(&self) {
        let entity = self.get_entity();
        entity
            .synched_data
            .define(pumpkin_data::tracked_data::fox::DATA_BABY_ID, false);
        entity
            .synched_data
            .define(pumpkin_data::tracked_data::fox::AGE_LOCKED, false);
        entity.synched_data.define(
            pumpkin_data::tracked_data::fox::TYPE_ID,
            VarInt(FoxVariant::DEFAULT.id()),
        );
        entity
            .synched_data
            .define(pumpkin_data::tracked_data::fox::FLAGS_ID, 0u8);
        entity.synched_data.define(
            pumpkin_data::tracked_data::fox::DATA_TRUSTED_ID_0,
            None::<Uuid>,
        );
        entity.synched_data.define(
            pumpkin_data::tracked_data::fox::DATA_TRUSTED_ID_1,
            None::<Uuid>,
        );

        let is_baby = entity.age.load(Ordering::Relaxed) < 0;
        if is_baby {
            entity.set_synced_data(pumpkin_data::tracked_data::fox::DATA_BABY_ID, true);
        }
        if self.is_age_locked() {
            entity.set_synced_data(pumpkin_data::tracked_data::fox::AGE_LOCKED, true);
        }
        entity.set_synced_data(
            pumpkin_data::tracked_data::fox::TYPE_ID,
            VarInt(self.get_variant().id()),
        );
        entity.set_synced_data(
            pumpkin_data::tracked_data::fox::FLAGS_ID,
            self.flags.load(Ordering::Relaxed),
        );
        self.sync_trusted();
    }

    fn mob_interact(&self, player: &Arc<Player>, item_stack: &mut ItemStack) -> bool {
        self.animal_interact(player, item_stack)
    }
}

#[cfg(test)]
mod tests {
    use super::goals::{FoxBreedGoal, alertable, has_shelter, is_path_clear};
    use super::*;
    use crate::entity::ai::goal::Goal;
    use crate::entity::ai::goal::GoalReach;
    use crate::entity::ai::goal::goal_selector::GoalSelector;
    use crate::entity::ai::test_support::world;
    use pumpkin_data::Block;
    use pumpkin_util::math::boundingbox::BoundingBox;
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_util::version::JavaMinecraftVersion;
    use pumpkin_world::chunk::ChunkData;
    use pumpkin_world::world::BlockFlags;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn spawn_fox(world: &Arc<World>, x: f64, y: f64, z: f64) -> Arc<FoxEntity> {
        let fox = FoxEntity::new(Entity::new(
            world.clone(),
            Vector3::new(x, y, z),
            &EntityType::FOX,
        ));
        fox.get_entity().on_ground.store(true, Ordering::Relaxed);
        fox.mob_init_data_tracker();
        world.add_entity_silent(fox.clone());
        fox
    }

    fn stone_floor(world: &Arc<World>, y: i32) {
        for chunk_x in -1..=1 {
            for chunk_z in -1..=1 {
                world.level.loaded_chunks.insert(
                    Vector2::new(chunk_x, chunk_z),
                    ChunkData::empty_sync(chunk_x, chunk_z),
                );
            }
        }
        let flags = BlockFlags::SKIP_BLOCK_ADDED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE;
        for x in -16..=16 {
            for z in -16..=16 {
                world.set_block_state(
                    &BlockPos::new(x, y, z),
                    Block::STONE.default_state.id,
                    flags,
                );
            }
        }
    }

    #[tokio::test]
    async fn trusted_slots_sync_to_entity_data_nbt_and_components() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let fox = spawn_fox(&world, 0.5, 64.0, 0.5);

        let baseline = fox
            .get_entity()
            .synched_data
            .get_non_default_values_for_version(&JavaMinecraftVersion::V_26_4);
        assert_eq!(
            baseline.as_deref(),
            Some(&[15u8, 0, 8, 255][..]),
            "default fox metadata should omit fox-specific fields"
        );
        fox.get_entity().synched_data.clear_dirty();

        let first = Uuid::from_u128(1);
        let second = Uuid::from_u128(2);
        let third = Uuid::from_u128(3);
        fox.add_trusted(first);
        fox.add_trusted(second);
        fox.add_trusted(third);
        assert_eq!(fox.trusted.load(), [Some(first), Some(third)]);
        assert!(fox.trusts(first));
        assert!(!fox.trusts(second));
        assert!(fox.trusts(third));
        assert!(
            fox.get_entity().synched_data.is_dirty(),
            "trusted UUIDs must dirty tracked data"
        );

        let packed = fox
            .get_entity()
            .synched_data
            .get_non_default_values_for_version(&JavaMinecraftVersion::V_26_4);
        assert_ne!(packed, baseline, "trusted UUIDs must sync to tracked data");

        fox.set_variant(FoxVariant::Snow);
        fox.set_sleeping(true);
        fox.set_sitting(true);
        fox.set_crouching(true);

        let mut nbt = NbtCompound::new();
        fox.mob_write_nbt(&mut nbt);

        let restored = spawn_fox(&world, 2.5, 64.0, 2.5);
        restored.mob_read_nbt(&nbt);
        assert_eq!(restored.get_variant(), FoxVariant::Snow);
        assert!(restored.is_sleeping());
        assert!(restored.is_sitting());
        assert!(restored.is_crouching());
        assert_eq!(restored.trusted.load(), [Some(first), Some(third)]);
        assert!(
            restored
                .get_entity()
                .synched_data
                .get_non_default_values_for_version(&JavaMinecraftVersion::V_26_4)
                .is_some()
        );

        let comp = restored
            .mob_get_component(DataComponent::FoxVariant)
            .ok_or("missing FoxVariant component")?;
        assert_eq!(
            comp.as_any()
                .downcast_ref::<FoxVariantImpl>()
                .map(|v| v.value.as_ref()),
            Some("snow")
        );
        restored.mob_apply_implicit_component(DataComponent::FoxVariant, "minecraft:red");
        assert_eq!(restored.get_variant(), FoxVariant::Red);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn mouth_item_pickup_splits_spits_and_drops_on_death() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        stone_floor(&world, 63);
        let fox = spawn_fox(&world, 0.5, 64.0, 0.5);

        let drop_ground = |item: &'static Item, count: u8| {
            let entity = Arc::new(ItemEntity::new_with_velocity(
                Entity::new(
                    world.clone(),
                    Vector3::new(0.5, 64.0, 0.5),
                    &EntityType::ITEM,
                ),
                ItemStack::new(count, item),
                Vector3::default(),
                0,
            ));
            world.add_entity_silent(entity.clone());
            entity
        };

        let emeralds = drop_ground(&Item::EMERALD, 3);
        crate::entity::mob::pick_up_nearby_items(fox.as_ref());
        assert!(emeralds.get_entity().is_removed());
        let held = fox.main_hand_item();
        assert_eq!((held.item.id, held.item_count), (Item::EMERALD.id, 1));
        assert!(
            fox.mob_entity.drop_chance(&EquipmentSlot::MAIN_HAND)
                >= MobEntity::GUARANTEED_DROP_CHANCE
        );

        let area = BoundingBox::new(Vector3::new(-4.0, 62.0, -4.0), Vector3::new(4.0, 68.0, 4.0));
        let remainder_emeralds: u8 = world
            .get_entities_at_box(&area)
            .into_iter()
            .filter_map(|e| {
                let item = e.get_item_entity()?;
                let stack = item.get_item_stack().lock().ok()?.clone();
                (stack.item.id == Item::EMERALD.id && item.get_pickup_delay() == 0)
                    .then_some(stack.item_count)
            })
            .sum();
        assert_eq!(
            remainder_emeralds, 2,
            "the rest of the stack drops with no pickup delay"
        );

        // With `ticks_since_eaten == 0`, the fox must not immediately replace an item.
        let berries = drop_ground(&Item::SWEET_BERRIES, 1);
        crate::entity::mob::pick_up_nearby_items(fox.as_ref());
        assert!(!berries.get_entity().is_removed());

        // After advancing a tick, edible food replaces non-edible mouth items and spits the old one.
        fox.ticks_since_eaten.store(1, Ordering::Relaxed);
        crate::entity::mob::pick_up_nearby_items(fox.as_ref());
        assert!(berries.get_entity().is_removed());
        assert_eq!(fox.main_hand_item().item.id, Item::SWEET_BERRIES.id);

        let spit_emerald = world
            .get_entities_at_box(&area)
            .into_iter()
            .filter_map(|e| {
                let item = e.get_item_entity()?;
                let stack = item.get_item_stack().lock().ok()?.clone();
                (stack.item.id == Item::EMERALD.id
                    && item.get_pickup_delay() == SPIT_ITEM_PICKUP_DELAY
                    && item.get_thrower() == Some(fox.get_entity().entity_uuid))
                .then_some(())
            })
            .count();
        assert_eq!(spit_emerald, 1, "displaced emerald should be spat out");

        // `pre_drop_death_loot` must drop and clear `MAIN_HAND` regardless of drop chance.
        fox.mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::new(1, &Item::FEATHER));
        fox.pre_drop_death_loot();
        assert!(fox.main_hand_item().is_empty());
        let dropped_feathers: u8 = world
            .get_entities_at_box(&area)
            .into_iter()
            .filter_map(|e| {
                let item = e.get_item_entity()?;
                let stack = item.get_item_stack().lock().ok()?.clone();
                (stack.item.id == Item::FEATHER.id).then_some(stack.item_count)
            })
            .sum();
        assert_eq!(dropped_feathers, 1);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn eating_timer_consumes_food_after_600_ticks_and_sleeping_zeroes_inputs() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        stone_floor(&world, 63);
        let fox = spawn_fox(&world, 0.5, 64.0, 0.5);

        fox.mob_entity.set_item_slot(
            &EquipmentSlot::MAIN_HAND,
            ItemStack::new(1, &Item::CHORUS_FRUIT),
        );
        for _ in 0..MIN_TICKS_BEFORE_EAT {
            fox.before_mob_ai_step();
            assert!(!fox.main_hand_item().is_empty());
        }
        assert!(
            fox.has_global_tick_reach(),
            "fox holding Chorus Fruit about to eat should report global tick reach"
        );

        fox.before_mob_ai_step();
        assert!(fox.main_hand_item().is_empty());
        assert_eq!(fox.ticks_since_eaten.load(Ordering::Relaxed), 0);

        fox.set_sleeping(true);
        fox.mob_entity
            .living_entity
            .jumping
            .store(true, Ordering::Relaxed);
        fox.mob_entity
            .living_entity
            .movement_input
            .store(Vector3::new(0.5, 0.2, 0.7));
        fox.before_mob_ai_step();
        assert!(!fox.mob_entity.living_entity.jumping.load(Ordering::Relaxed));
        let input = fox.mob_entity.living_entity.movement_input.load();
        assert_eq!(input, Vector3::new(0.0, 0.2, 0.0));

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn goals_is_path_clear_breed_state_clear_sleep_shelter_and_reach() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        stone_floor(&world, 63);
        let fox = spawn_fox(&world, 0.5, 64.0, 0.5);
        let partner = spawn_fox(&world, 0.5, 64.0, 0.5);

        // Zero delta (xdiff == 0, zdiff == 0) must not produce NaN.
        assert!(is_path_clear(fox.as_ref(), partner.as_ref()));
        world.set_block_state(
            &BlockPos::new(0, 66, 0),
            Block::STONE.default_state.id,
            BlockFlags::SKIP_BLOCK_ADDED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE,
        );
        assert!(!is_path_clear(fox.as_ref(), partner.as_ref()));

        // FoxBreedGoal::start clears temporary states on both self and partner.
        fox.mob_entity.set_love_ticks(600, None);
        partner.mob_entity.set_love_ticks(600, None);
        fox.set_sitting(true);
        partner.set_sleeping(true);
        partner.set_sitting(true);
        let mut breed = FoxBreedGoal::new(1.0);
        assert!(breed.can_start(fox.as_ref()));
        breed.start(fox.as_ref());
        assert!(!fox.is_sitting());
        assert!(!partner.is_sleeping());
        assert!(!partner.is_sitting());

        // `alertable` ignores sleeping/sneaking/trusted foxes and reacts to chickens/rabbits.
        assert!(!alertable(fox.as_ref(), &fox));
        let chicken = crate::entity::r#type::from_type(
            &EntityType::CHICKEN,
            Vector3::new(3.5, 64.0, 0.5),
            &world,
            Uuid::new_v4(),
        );
        world.add_entity_silent(chicken);
        assert!(alertable(fox.as_ref(), &fox));
        let _ = has_shelter(fox.as_ref());

        // Verify Fox's goal_selector and target_selector goals report tick_reach.
        let mut goals_reach = GoalReach::default();
        assert!(
            GoalSelector::tick_reach(
                &fox.mob_entity.goals_selector,
                fox.as_ref(),
                &mut goals_reach
            )
            .is_some(),
            "every goal in FoxEntity::goals_selector must implement tick_reach"
        );
        let mut target_reach = GoalReach::default();
        assert!(
            GoalSelector::tick_reach(
                &fox.mob_entity.target_selector,
                fox.as_ref(),
                &mut target_reach
            )
            .is_some(),
            "every goal in FoxEntity::target_selector must implement tick_reach"
        );

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn breeding_cooldown_persists_in_age_and_panic_is_observable() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        stone_floor(&world, 63);
        let parent_a = spawn_fox(&world, 0.5, 64.0, 0.5);
        let parent_b = spawn_fox(&world, 1.5, 64.0, 0.5);

        assert_eq!(
            parent_a.get_ambient_sound_interval(),
            crate::entity::passive::animal::DEFAULT_AMBIENT_SOUND_INTERVAL
        );

        parent_a.mob_entity.set_love_ticks(600, None);
        parent_b.mob_entity.set_love_ticks(600, None);
        crate::entity::ai::goal::breed::BreedGoal::breed(
            parent_a.as_ref(),
            parent_b.as_ref(),
            |_| {},
        );
        assert_eq!(parent_a.get_age(), 6000);
        assert_eq!(parent_b.get_age(), 6000);
        assert!(!parent_a.mob_entity.is_breeding_ready());
        assert!(!parent_b.mob_entity.is_breeding_ready());

        let mut nbt = NbtCompound::new();
        parent_a.write_custom_nbt(&mut nbt);
        let reloaded = spawn_fox(&world, 3.5, 64.0, 0.5);
        reloaded.read_custom_nbt(&nbt);
        assert_eq!(reloaded.get_age(), 6000);
        assert!(!reloaded.mob_entity.is_breeding_ready());

        // Panic runs directly as EscapeDangerGoal so `EntityBase::is_panicking` observes it,
        // while a defending fox does not panic.
        let panicker = spawn_fox(&world, -3.5, 64.0, 0.5);
        let defender = spawn_fox(&world, -6.5, 64.0, 0.5);
        defender.set_defending(true);
        panicker.damage(
            panicker.as_ref(),
            1.0,
            pumpkin_data::damage::DamageType::CACTUS,
        );
        defender.damage(
            defender.as_ref(),
            1.0,
            pumpkin_data::damage::DamageType::CACTUS,
        );
        let panicked = (1..=20).any(|tick| {
            for fox in [&panicker, &defender] {
                fox.get_entity().tick_count.store(tick, Ordering::Relaxed);
                fox.mob_entity.server_ai_step(fox.as_ref(), fox.as_ref());
            }
            EntityBase::is_panicking(panicker.as_ref())
        });
        assert!(panicked, "fox did not report panic through is_panicking");
        assert!(
            !EntityBase::is_panicking(defender.as_ref()),
            "defending fox must not panic"
        );

        world.level.shutdown().await;
        Ok(())
    }
}
