pub(super) mod ai;

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicI32, Ordering},
};
use uuid::Uuid;

use pumpkin_data::BlockState;
use pumpkin_data::damage::DamageType;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::{EntityStatus, EntityType};
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::potion::Effect;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_inventory::inventory::SimpleInventory;
use pumpkin_inventory::mount_screen_handler::MountScreenHandler;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::bedrock::server::ActorEventID;
use pumpkin_util::Hand;
use pumpkin_util::math::position::BlockPos;
use rand::RngExt;

use crate::entity::ageable::{AgeableData, AgeableMob};
use crate::entity::ai::brain::Brain;
use crate::entity::ai::brain::memory::{PackedMemories, types};
use crate::entity::ai::control::smooth_swimming_look_control::SmoothSwimmingLookControl;
use crate::entity::ai::control::smooth_swimming_move_control::SmoothSwimmingMoveControl;
use crate::entity::ai::pathfinder::Navigator;
use crate::entity::ai::pathfinder::node::PathType;
use crate::entity::custom_sound::CustomSound;
use crate::entity::mob::equipment::{EquipmentSlotContainer, equip_on_target};
use crate::entity::mob::spawn::SpawnRuleLevel;
use crate::entity::mob::spawn::{EntitySpawnReason, SpawnGroupData};
use crate::entity::mob::{Mob, MobEntity};
use crate::entity::passive::abstract_horse::bedrock_equip_slot_nbt;
use crate::entity::passive::animal::Animal;
use crate::entity::passive::tamable::{TamableAnimal, TamableData};
use crate::entity::passive::water_animal;
use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase};
use crate::world::World;

pub(super) const SMALL_RESTRICTION_RADIUS: i32 = 16;
pub(super) const LARGE_RESTRICTION_RADIUS: i32 = 32;
pub(super) const RESTRICTION_RADIUS_BUFFER: i32 = 8;
pub(super) const EFFECT_DURATION: i32 = 60;
pub(super) const EFFECT_REFRESH_RATE: i64 = 40;
pub(super) const NAUTILUS_WATER_RESISTANCE: f64 = 0.9;
pub(super) const IN_WATER_SPEED_MODIFIER: f32 = 0.011;
pub(super) const DASH_COOLDOWN_TICKS: i32 = 40;
pub(super) const DASH_MINIMUM_DURATION_TICKS: i32 = 5;
const NAUTILUS_TOTAL_AIR_SUPPLY: i32 = 300;
const DRY_OUT_DAMAGE: f32 = 2.0;

pub(super) struct AbstractNautilusData {
    pub(super) ageable_data: AgeableData,
    pub(super) tamable_data: TamableData,
    pub(super) is_dashing: AtomicBool,
    pub(super) dash_cooldown: AtomicI32,
    pub(super) inventory: Arc<SimpleInventory>,
}

impl Default for AbstractNautilusData {
    fn default() -> Self {
        Self {
            ageable_data: AgeableData::default(),
            tamable_data: TamableData::default(),
            is_dashing: AtomicBool::new(false),
            dash_cooldown: AtomicI32::new(0),
            inventory: Arc::new(SimpleInventory::new(0)),
        }
    }
}

pub(super) fn init_abstract_nautilus_mob(mut mob_entity: MobEntity) -> MobEntity {
    mob_entity.brain_attack_target_filter = Some(|_| true);
    *mob_entity
        .move_control
        .get_mut()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Box::new(
        SmoothSwimmingMoveControl::new(85, 10, IN_WATER_SPEED_MODIFIER, 0.0, true),
    );
    *mob_entity
        .look_control
        .get_mut()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Box::new(SmoothSwimmingLookControl::new(10));
    let navigator = mob_entity
        .navigator
        .get_mut()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *navigator = Navigator::water_bound(false);
    navigator.set_pathfinding_malus(PathType::Water, 0.0);
    mob_entity
}

pub(super) fn set_nautilus_dashing(
    entity: &Entity,
    data: &AbstractNautilusData,
    dash_key: pumpkin_data::tracked_data::TrackedData,
    dashing: bool,
) {
    let changed = data.is_dashing.swap(dashing, Ordering::Relaxed) != dashing;
    entity.set_synced_data(dash_key, dashing);
    if changed && entity.tick_count.load(Ordering::Relaxed) > 0 {
        let _ = data.dash_cooldown.compare_exchange(
            0,
            DASH_COOLDOWN_TICKS,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }
}

pub(super) fn tick_abstract_nautilus(
    mob: &dyn Mob,
    dash_cooldown: &AtomicI32,
    is_dashing: bool,
    set_dashing: impl FnOnce(bool),
    dash_ready_sound: impl FnOnce() -> Sound,
) {
    let mob_entity = mob.get_mob_entity();
    let entity = &mob_entity.living_entity.entity;

    if let Some(passenger) = mob_entity.first_passenger()
        && let Some(player) = passenger.cast_any().downcast_ref::<Player>()
    {
        let world = entity.world.load();
        let has_effect = player
            .living_entity
            .has_effect(&StatusEffect::BREATH_OF_THE_NAUTILUS);
        if !has_effect || world.get_world_age() % EFFECT_REFRESH_RATE == 0 {
            player.add_effect(Effect {
                effect_type: &StatusEffect::BREATH_OF_THE_NAUTILUS,
                duration: EFFECT_DURATION,
                amplifier: 0,
                ambient: true,
                show_particles: true,
                show_icon: true,
                blend: true,
            });
        }
    }

    if is_dashing
        && dash_cooldown.load(Ordering::Relaxed) < DASH_COOLDOWN_TICKS - DASH_MINIMUM_DURATION_TICKS
    {
        set_dashing(false);
    }

    let cooldown = dash_cooldown.load(Ordering::Relaxed);
    if cooldown > 0 {
        let next = cooldown - 1;
        dash_cooldown.store(next, Ordering::Relaxed);
        if next == 0 {
            mob.make_sound(dash_ready_sound());
        }
    }
}

pub(super) fn travel_in_water_abstract_nautilus(mob: &dyn Mob, caller: &dyn EntityBase) {
    let living = &mob.get_mob_entity().living_entity;
    let entity = &living.entity;
    entity.update_velocity_from_input(living.movement_input.load(), f64::from(living.get_speed()));
    living.make_move(caller);
    entity
        .velocity
        .store(entity.velocity.load() * NAUTILUS_WATER_RESISTANCE);
}

pub(super) fn check_nautilus_restriction(mob: &dyn Mob) {
    let entity = mob.get_entity();
    if entity.is_leashed() || entity.has_passengers() || !mob.is_tamed() {
        return;
    }
    let is_baby = mob.as_ageable().is_some_and(AgeableMob::is_baby);
    let has_saddle = !mob
        .get_mob_entity()
        .living_entity
        .entity_equipment
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&EquipmentSlot::SADDLE)
        .is_empty();
    let radius = if is_baby || has_saddle {
        SMALL_RESTRICTION_RADIUS
    } else {
        LARGE_RESTRICTION_RADIUS
    };
    let mob_entity = mob.get_mob_entity();
    let current_radius = mob_entity.position_target_range.load(Ordering::Relaxed);
    let block_pos = entity.block_pos.load();
    let max_dist_sq = i64::from(radius + RESTRICTION_RADIUS_BUFFER).pow(2);
    if current_radius >= 0
        && i64::from(
            mob_entity
                .position_target
                .load()
                .squared_distance(&block_pos),
        ) < max_dist_sq
        && radius == current_radius
    {
        return;
    }
    mob_entity.set_home_to(block_pos, radius);
}

pub(super) fn nautilus_is_aggravated(mob: &dyn Mob) -> bool {
    mob.get_mob_entity().with_brain(mob, |brain| {
        brain.has_memory_value(types::ANGRY_AT.id())
            || brain.has_memory_value(types::ATTACK_TARGET.id())
    })
}

pub(super) fn nautilus_is_mob_controlled(mob: &dyn Mob) -> bool {
    mob.get_mob_entity()
        .first_passenger()
        .is_some_and(|passenger| passenger.get_mob().is_some())
}

pub(super) fn on_nautilus_damaged(
    mob: &dyn Mob,
    source: Option<&dyn EntityBase>,
    cause: Option<&dyn EntityBase>,
) {
    if let Some(attacker) = cause.or(source)
        && attacker.get_living_entity().is_some()
    {
        ai::set_anger_target(mob, attacker);
    }
}

pub(super) fn open_nautilus_inventory_screen(
    mob: &dyn Mob,
    inventory: &Arc<SimpleInventory>,
    player: &Arc<Player>,
) -> bool {
    let entity = mob.get_entity();
    if (entity.has_passengers() && !entity.has_passenger(player.entity_id())) || !mob.is_tamed() {
        return false;
    }
    let Some(mount) = entity.world.load().get_entity_by_id(entity.entity_id) else {
        return false;
    };
    let mount = Arc::downgrade(&mount);
    let inventory = inventory.clone();
    player.open_mount_screen(
        0,
        entity.entity_id,
        0,
        bedrock_equip_slot_nbt("minecraft:saddle", 0),
        |sync_id, player_inventory| {
            let mut handler = MountScreenHandler::new(
                sync_id,
                player_inventory,
                inventory,
                Arc::new(EquipmentSlotContainer::new(
                    mount.clone(),
                    EquipmentSlot::SADDLE,
                )),
                Arc::new(EquipmentSlotContainer::new(
                    mount.clone(),
                    EquipmentSlot::BODY,
                )),
                0,
            );
            handler.bedrock_equip_slot = Some(0);
            handler.validity_check = Some(Box::new(move |player| {
                let Some(player) = player.as_any().downcast_ref::<Player>() else {
                    return false;
                };
                mount.upgrade().is_some_and(|mount| {
                    mount.get_entity().is_alive()
                        && player.can_interact_with_entity(mount.as_ref(), 4.0)
                })
            }));
            Arc::new(Mutex::new(handler))
        },
    )
}

pub(super) fn handle_nautilus_start_jump(
    mob: &dyn Mob,
    dash_cooldown: &AtomicI32,
    dash_sound: Sound,
    set_dashing: impl FnOnce(bool),
) {
    if dash_cooldown.load(Ordering::Relaxed) > 0 {
        return;
    }
    mob.make_sound(dash_sound);
    let entity = mob.get_entity();
    entity
        .world
        .load()
        .emit_game_event(GameEvent::EntityAction.name(), entity.pos.load());
    set_dashing(true);
}

pub(super) fn nautilus_is_food(mob: &dyn Mob, item_stack: &ItemStack) -> bool {
    if mob.is_tamed() || mob.as_ageable().is_some_and(AgeableMob::is_baby) {
        item_stack.item.has_tag(&tag::Item::MINECRAFT_NAUTILUS_FOOD)
    } else {
        item_stack
            .item
            .has_tag(&tag::Item::MINECRAFT_NAUTILUS_TAMING_ITEMS)
    }
}

pub(super) fn consume_nautilus_food(player: &Arc<Player>, item_stack: &mut ItemStack) {
    if item_stack
        .item
        .has_tag(&tag::Item::MINECRAFT_NAUTILUS_BUCKET_FOOD)
    {
        crate::item::items::bucket::fill_bucket_stack(
            item_stack,
            player,
            &pumpkin_data::item::Item::WATER_BUCKET,
        );
    } else {
        item_stack.decrement_unless_creative(player.gamemode.load(), 1);
    }
}

pub(super) fn interact_abstract_nautilus<M: Animal>(
    mob: &M,
    player: &Arc<Player>,
    item_stack: &mut ItemStack,
    is_tame: bool,
    on_tamed: impl FnOnce(Uuid),
    open_inventory: impl FnOnce(&Arc<Player>) -> bool,
) -> bool {
    let mob_entity = mob.get_mob_entity();
    let entity = &mob_entity.living_entity.entity;

    if mob.as_ageable().is_some_and(AgeableMob::is_baby) {
        return mob.animal_interact(player, item_stack);
    }

    if is_tame && player.get_entity().is_sneaking() {
        open_inventory(player);
        return true;
    }

    if !item_stack.is_empty() {
        if !is_tame && mob.is_food(item_stack) {
            mob.use_player_item(player, item_stack);
            let world = entity.world.load();
            if mob.get_random().random_range(0..3) == 0 && mob.approve_taming(player) {
                on_tamed(player.gameprofile.id);
                mob_entity
                    .navigator
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .stop();
                world.send_entity_status(
                    entity,
                    EntityStatus::TamingSucceeded,
                    ActorEventID::TamingSucceeded,
                );
            } else {
                world.send_entity_status(
                    entity,
                    EntityStatus::TamingFailed,
                    ActorEventID::TamingFailed,
                );
            }
            mob.play_eating_sound();
            return true;
        }

        if mob.is_food(item_stack)
            && mob_entity.living_entity.health.load() < mob_entity.living_entity.get_max_health()
        {
            let heal = item_stack
                .get_data_component::<pumpkin_data::data_component_impl::FoodImpl>()
                .map_or(1.0, |food| 2.0 * food.nutrition as f32);
            mob.use_player_item(player, item_stack);
            mob_entity.living_entity.heal(heal);
            mob.play_eating_sound();
            return true;
        }

        if equip_on_target(mob, player, item_stack) {
            return true;
        }
    }

    if is_tame && !player.get_entity().is_sneaking() && !mob.is_food(item_stack) {
        let world = player.world();
        if let Some(vehicle) = world.get_entity_by_id(entity.entity_id)
            && let Some(passenger) = world.get_player_by_id(player.entity_id())
        {
            entity.try_add_passenger(vehicle, passenger as Arc<dyn EntityBase>);
            if !entity.has_passengers() {
                mob_entity.clear_home();
            }
            return true;
        }
    }

    mob.animal_interact(player, item_stack)
}

pub(super) fn nautilus_requires_custom_persistence(mob: &dyn Mob) -> bool {
    let entity = mob.get_entity();
    entity.has_vehicle() || entity.is_leashed() || mob.is_tamed()
}

pub(super) fn nautilus_can_use_slot(mob: &dyn Mob, slot: &EquipmentSlot) -> bool {
    (*slot != EquipmentSlot::SADDLE && *slot != EquipmentSlot::BODY)
        || (mob.get_mob_entity().living_entity.is_alive()
            && mob.as_ageable().is_none_or(|a| !a.is_baby())
            && mob.is_tamed())
}

pub(super) fn nautilus_equip_sound(entity: &Entity, slot: &EquipmentSlot) -> Option<Sound> {
    if *slot != EquipmentSlot::SADDLE {
        return None;
    }
    Some(if entity.is_under_water() {
        Sound::ItemNautilusSaddleUnderwaterEquip
    } else {
        Sound::ItemNautilusSaddleEquip
    })
}

pub struct NautilusEntity {
    pub mob_entity: MobEntity,
    data: AbstractNautilusData,
}

impl NautilusEntity {
    #[must_use]
    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_entity = init_abstract_nautilus_mob(MobEntity::new(entity));
        let nautilus = Arc::new(Self {
            mob_entity,
            data: AbstractNautilusData::default(),
        });
        nautilus.mob_entity.with_brain(nautilus.as_ref(), |_| {});
        nautilus
    }

    #[must_use]
    pub fn is_dashing(&self) -> bool {
        self.data.is_dashing.load(Ordering::Relaxed)
    }

    pub fn set_dashing(&self, dashing: bool) {
        set_nautilus_dashing(
            self.get_entity(),
            &self.data,
            pumpkin_data::tracked_data::nautilus::DASH,
            dashing,
        );
    }

    #[must_use]
    pub fn get_dash_sound(&self) -> Sound {
        if self.get_entity().is_under_water() {
            Sound::EntityNautilusDash
        } else {
            Sound::EntityNautilusDashLand
        }
    }

    #[must_use]
    pub fn get_dash_ready_sound(&self) -> Sound {
        if self.get_entity().is_under_water() {
            Sound::EntityNautilusDashReady
        } else {
            Sound::EntityNautilusDashReadyLand
        }
    }

    fn handle_air_supply(&self, pre_tick_air_supply: i32) {
        water_animal::handle_air_supply(
            self,
            pre_tick_air_supply,
            self,
            self.get_entity().is_in_water(),
            NAUTILUS_TOTAL_AIR_SUPPLY,
            DRY_OUT_DAMAGE,
            DamageType::DRY_OUT,
        );
    }
}

impl AgeableMob for NautilusEntity {
    fn get_ageable_data(&self) -> &AgeableData {
        &self.data.ageable_data
    }
}

impl Animal for NautilusEntity {
    fn play_eating_sound(&self) {
        self.make_sound(if self.is_baby() {
            Sound::EntityBabyNautilusEat
        } else {
            Sound::EntityNautilusEat
        });
    }

    fn is_food(&self, item_stack: &ItemStack) -> bool {
        nautilus_is_food(self, item_stack)
    }

    fn use_player_item(&self, player: &Arc<Player>, item_stack: &mut ItemStack) {
        consume_nautilus_food(player, item_stack);
    }

    fn get_breed_offspring(&self, _partner: &dyn EntityBase) -> Arc<dyn EntityBase> {
        let entity = self.get_entity();
        let baby = Self::new(Entity::new(
            entity.world.load_full(),
            entity.pos.load(),
            &EntityType::NAUTILUS,
        ));
        if self.is_tame() {
            baby.set_owner(self.get_owner());
            baby.set_tame(true);
        }
        baby
    }
}

impl TamableAnimal for NautilusEntity {
    fn get_tamable_data(&self) -> &TamableData {
        &self.data.tamable_data
    }
}

impl CustomSound for NautilusEntity {
    fn hurt_sound(&self) -> Option<Sound> {
        let is_under_water = self.get_entity().is_under_water();
        Some(if self.is_baby() {
            if is_under_water {
                Sound::EntityBabyNautilusHurt
            } else {
                Sound::EntityBabyNautilusHurtLand
            }
        } else if is_under_water {
            Sound::EntityNautilusHurt
        } else {
            Sound::EntityNautilusHurtLand
        })
    }

    fn death_sound(&self) -> Option<Sound> {
        let is_under_water = self.get_entity().is_under_water();
        Some(if self.is_baby() {
            if is_under_water {
                Sound::EntityBabyNautilusDeath
            } else {
                Sound::EntityBabyNautilusDeathLand
            }
        } else if is_under_water {
            Sound::EntityNautilusDeath
        } else {
            Sound::EntityNautilusDeathLand
        })
    }
}

impl Mob for NautilusEntity {
    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn as_ageable(&self) -> Option<&dyn AgeableMob> {
        Some(self)
    }

    fn as_animal(&self) -> Option<&dyn Animal> {
        Some(self)
    }

    fn as_tamable(&self) -> Option<&dyn TamableAnimal> {
        Some(self)
    }

    fn as_custom_sound(&self) -> Option<&dyn CustomSound> {
        Some(self)
    }

    fn make_brain(&self, packed: &PackedMemories) -> Brain {
        ai::make_nautilus_brain(self, packed)
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        self.mob_entity.tick_brain(self);
        ai::update_activity(self);
        check_nautilus_restriction(self);
    }

    fn finalize_spawn(
        &self,
        _world: &Arc<World>,
        _reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        ai::init_memories(self);
        self.finalize_spawn_super(group_data)
    }

    fn check_spawn_obstruction(&self, level: &dyn SpawnRuleLevel) -> bool {
        level.world().is_unobstructed(self.get_entity())
    }

    fn get_walk_target_value_in(&self, _pos: &BlockPos, _level: &dyn SpawnRuleLevel) -> f32 {
        0.0
    }

    fn mob_is_pushed_by_fluids(&self) -> bool {
        false
    }

    fn travel_in_water(&self, caller: &dyn EntityBase, _gravity: f64, _falling: bool) {
        travel_in_water_abstract_nautilus(self, caller);
    }

    fn mob_max_air_supply(&self) -> i32 {
        NAUTILUS_TOTAL_AIR_SUPPLY
    }

    fn base_tick(&self) {
        if self.mob_entity.is_no_ai() {
            self.mob_entity.living_entity.tick_air_supply(self);
        } else {
            self.handle_air_supply(self.get_entity().air_supply.load(Ordering::Relaxed));
        }
    }

    fn requires_custom_persistence(&self) -> bool {
        nautilus_requires_custom_persistence(self)
    }

    fn remove_when_far_away(&self, _distance_sq: f64) -> bool {
        true
    }

    fn can_be_leashed(&self) -> bool {
        !nautilus_is_aggravated(self)
    }

    fn is_tamed(&self) -> bool {
        self.is_tame()
    }

    fn get_owner_uuid(&self) -> Option<Uuid> {
        self.get_owner()
    }

    fn mob_controlling_passenger(&self) -> Option<Arc<dyn EntityBase>> {
        self.saddled_controlling_passenger(None)
    }

    fn mob_can_jump(&self) -> bool {
        self.is_saddled()
    }

    fn mob_handle_start_jump(&self, _jump_scale: i32) {
        handle_nautilus_start_jump(
            self,
            &self.data.dash_cooldown,
            self.get_dash_sound(),
            |dashing| {
                self.set_dashing(dashing);
            },
        );
    }

    fn mob_open_custom_inventory_screen(&self, player: &Arc<Player>) -> bool {
        open_nautilus_inventory_screen(self, &self.data.inventory, player)
    }

    fn can_dispenser_equip_into_slot(&self, slot: &EquipmentSlot) -> bool {
        *slot == EquipmentSlot::BODY
            || *slot == EquipmentSlot::SADDLE
            || self.mob_entity.can_pick_up_loot()
    }

    fn can_use_slot(&self, slot: &EquipmentSlot) -> bool {
        nautilus_can_use_slot(self, slot)
    }

    fn get_equip_sound(&self, slot: &EquipmentSlot) -> Option<Sound> {
        nautilus_equip_sound(self.get_entity(), slot)
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        let is_under_water = self.get_entity().is_under_water();
        Some(if self.is_baby() {
            if is_under_water {
                Sound::EntityBabyNautilusAmbient
            } else {
                Sound::EntityBabyNautilusAmbientLand
            }
        } else if is_under_water {
            Sound::EntityNautilusAmbient
        } else {
            Sound::EntityNautilusAmbientLand
        })
    }

    fn mob_get_swim_sound(&self) -> Option<Sound> {
        Some(if self.is_baby() {
            Sound::EntityBabyNautilusSwim
        } else {
            Sound::EntityNautilusSwim
        })
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {}

    fn on_damage_with_context(
        &self,
        _damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        on_nautilus_damaged(self, source, cause);
        true
    }

    fn mob_init_data_tracker(&self) {
        self.get_entity().set_synced_data(
            pumpkin_data::tracked_data::nautilus::DASH,
            self.is_dashing(),
        );
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.mob_entity
            .read_legacy_saddle(nbt.get_bool("Saddled") == Some(true));
    }

    fn mob_tick(&self, _caller: &dyn EntityBase) {
        tick_abstract_nautilus(
            self,
            &self.data.dash_cooldown,
            self.is_dashing(),
            |dashing| self.set_dashing(dashing),
            || self.get_dash_ready_sound(),
        );
    }

    fn mob_interact_with_hand(
        &self,
        _player: &Arc<Player>,
        _item_stack: &mut ItemStack,
        _hand: Hand,
    ) -> Option<bool> {
        self.mob_entity
            .persistence_required
            .store(true, Ordering::Relaxed);
        None
    }

    fn mob_interact(&self, player: &Arc<Player>, item_stack: &mut ItemStack) -> bool {
        interact_abstract_nautilus(
            self,
            player,
            item_stack,
            self.is_tame(),
            |owner| self.tame(owner),
            |player| self.mob_open_custom_inventory_screen(player),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::world;
    use pumpkin_util::math::vector3::Vector3;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn nautilus_air_supply_dries_out_on_land_and_resets_in_water() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let nautilus = NautilusEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::NAUTILUS,
        ));
        let entity = nautilus.get_entity();
        entity.air_supply.store(1, Ordering::Relaxed);
        entity.touching_water.store(false, Ordering::Relaxed);

        for tick in 1..=20 {
            nautilus.base_tick();
            assert_eq!(entity.air_supply.load(Ordering::Relaxed), 1 - tick);
        }
        // Tick 21 hits -20, resets to 0, and deals 2.0 DRY_OUT damage.
        let living = &nautilus.mob_entity.living_entity;
        assert!(living.get_last_damage_source().is_none());
        nautilus.base_tick();
        assert_eq!(entity.air_supply.load(Ordering::Relaxed), 0);
        assert_eq!(
            living.get_last_damage_source(),
            Some((DamageType::DRY_OUT, 0))
        );
        assert!((living.last_damage_taken.load() - DRY_OUT_DAMAGE).abs() < 1e-6);

        entity.touching_water.store(true, Ordering::Relaxed);
        nautilus.base_tick();
        assert_eq!(
            entity.air_supply.load(Ordering::Relaxed),
            NAUTILUS_TOTAL_AIR_SUPPLY
        );

        world.level.shutdown().await;
        Ok(())
    }

    /// Bug #1 (nautilus): mounting a nautilus must give the rider
    /// `Breath of the Nautilus`. The effect is applied by the nautilus tick,
    /// so a passenger that is mounted through `add_passenger_with_force`
    /// (which fires `on_started_riding` immediately) must receive it once
    /// the nautilus ticks.
    #[tokio::test]
    async fn nautilus_grants_breath_of_the_nautilus_to_rider() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, _peer) = crate::entity::ai::test_support::java_sound_recipient(
            &server,
            &world,
            "NautilusRider",
        )?;

        let nautilus = NautilusEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::NAUTILUS,
        ));
        // Mount the player. `add_passenger_with_force` fires
        // `on_started_riding` right away, matching the vanilla mount path.
        let mounted = nautilus.get_entity().add_passenger_with_force(
            nautilus.clone() as _,
            player.clone() as _,
            true,
        );
        assert!(mounted, "player should be mounted on the nautilus");

        assert!(
            !player
                .living_entity
                .has_effect(&StatusEffect::BREATH_OF_THE_NAUTILUS),
            "effect should not be present before the first tick"
        );
        // The effect is applied by `tick_abstract_nautilus`, which runs from
        // `mob_tick` inside the full mob tick (not `base_tick`).
        nautilus.tick(nautilus.as_ref(), &server);
        assert!(
            player
                .living_entity
                .has_effect(&StatusEffect::BREATH_OF_THE_NAUTILUS),
            "nautilus tick should grant Breath of the Nautilus to its rider"
        );

        world.level.shutdown().await;
        Ok(())
    }
}
