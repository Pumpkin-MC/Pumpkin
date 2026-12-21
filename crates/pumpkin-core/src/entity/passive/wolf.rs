use std::sync::{
    Arc, Weak,
    atomic::{AtomicU8, Ordering},
};

use crate::entity::ai::pathfinder::node::PathType;
use crate::entity::crackiness::Crackiness;
use crate::entity::mob::spawn::{EntitySpawnReason, SpawnGroupData};
use crate::world::World;
use crossbeam::atomic::AtomicCell;
use pumpkin_data::BlockState;
use pumpkin_data::damage::DamageType;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::data_component_impl::{
    DataComponentImpl, WolfCollarImpl, WolfSoundVariantImpl, WolfVariantImpl,
};
use pumpkin_data::dye_color::DyeColor;
use pumpkin_data::entity::{EntityStatus, EntityType, entity_from_egg};
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data::wolf;
use pumpkin_data::wolf_sound_variant::WolfSoundVariant;
use pumpkin_data::wolf_variant::WolfVariant;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

use crate::entity::custom_sound::CustomSound;
use crate::entity::{
    Entity, EntityBase, EntityInteraction, GearDamage,
    ageable::AgeableMob,
    ai::behavior::{
        fleeing::{self, Flee},
        hunting::{self, Hunt},
    },
    ai::goal::{
        active_target::TargetCondition, beg::BegGoal, breed::BreedGoal,
        escape_danger::EscapeDangerGoal, follow_owner::FollowOwnerGoal,
        leap_at_target::LeapAtTargetGoal, look_around::RandomLookAroundGoal,
        look_at_entity::LookAtEntityGoal, melee_attack::MeleeAttackGoal,
        owner_hurt_by_target::OwnerHurtByTargetGoal, owner_hurt_target::OwnerHurtTargetGoal,
        reset_universal_anger::ResetUniversalAngerGoal, revenge::RevengeGoal,
        sit_when_ordered_to::SitWhenOrderedToGoal, swim::SwimGoal, wander_around::WanderAroundGoal,
    },
    ai::target_match::TargetMatch,
    mob::{
        Mob, MobEntity,
        neutral::{NeutralData, NeutralMob},
    },
    passive::{
        animal::{Animal, get_mixed_color},
        llama::as_llama,
        tamable::{TamableAnimal, TamableData, is_untamed},
    },
    player::Player,
};
use crate::item::items::spawn_egg::entity_type_from_spawn_egg_stack;
use crate::plugin::api::events::entity::entity_target::TargetReason;

const WOLF_PREY: TargetMatch =
    TargetMatch::AnyOf(&[&EntityType::SHEEP, &EntityType::RABBIT, &EntityType::FOX]);

const WOLF_FLEES: &[Flee] = &[Flee::new(3, TargetMatch::LLAMA_LIKE, 24.0, 1.5, 1.5)
    .confirmed_by(|wolf, threat| {
        is_untamed(wolf)
            && as_llama(threat)
                .is_some_and(|llama| llama.get_strength() >= wolf.get_random().random_range(0..5))
    })
    .dropping_target()];

const WOLF_HUNTS: &[Hunt] = &[
    Hunt::new(4, TargetMatch::Type(&EntityType::PLAYER), true).when(TargetCondition::AngryAt),
    Hunt::new(5, WOLF_PREY, false).when(TargetCondition::Untamed),
    hunting::baby_turtles(6, false).when(TargetCondition::Untamed),
    Hunt::new(7, TargetMatch::SKELETON_LIKE, false),
];

#[derive(Clone, Copy)]
enum Wetness {
    Dry,
    Wet,
    Shaking(f32),
}

pub struct WolfEntity {
    wetness: AtomicCell<Wetness>,
    pub mob_entity: MobEntity,
    pub variant: AtomicU8,
    pub sound_variant: AtomicU8,
    pub collar_color: AtomicU8,
    pub tamable_data: TamableData,
    pub ageable_data: crate::entity::ageable::AgeableData,
    pub neutral_data: NeutralData,
}

impl WolfEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_entity = MobEntity::new(entity);
        {
            let mut navigator = mob_entity
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            navigator.set_can_float(true);
            navigator.set_pathfinding_malus(PathType::PowderSnow, -1.0);
            navigator.set_pathfinding_malus(PathType::DangerPowderSnow, -1.0);
        };
        let wolf = Self {
            wetness: AtomicCell::new(Wetness::Dry),
            mob_entity,
            variant: AtomicU8::new(WolfVariant::Pale.id()),
            sound_variant: AtomicU8::new(WolfSoundVariant::Classic as u8),
            collar_color: AtomicU8::new(DyeColor::Red.id()),
            tamable_data: TamableData::default(),
            ageable_data: crate::entity::ageable::AgeableData::default(),
            neutral_data: NeutralData::default(),
        };
        let mob_arc = Arc::new(wolf);
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;

            // Goal selector (matching Vanilla registerGoals):
            // 1: SwimGoal (FloatGoal)
            goal_selector.add_goal(1, Box::new(SwimGoal::default()));
            // 1: EscapeDangerGoal (TamableAnimalPanicGoal)
            goal_selector.add_goal(
                1,
                EscapeDangerGoal::tamable(1.5)
                    .with_panic_tag(|_| &tag::DamageType::MINECRAFT_PANIC_ENVIRONMENTAL_CAUSES),
            );
            // 2: SitWhenOrderedToGoal
            goal_selector.add_goal(2, Box::new(SitWhenOrderedToGoal::new()));
            // 3: WolfAvoidEntityGoal (Llama)
            fleeing::apply(goal_selector, WOLF_FLEES);
            // 4: LeapAtTargetGoal
            goal_selector.add_goal(4, Box::new(LeapAtTargetGoal::new(0.4)));
            // 5: MeleeAttackGoal
            goal_selector.add_goal(5, Box::new(MeleeAttackGoal::new(1.0, true)));
            // 6: FollowOwnerGoal
            goal_selector.add_goal(6, FollowOwnerGoal::new(1.0, 10.0, 2.0));
            // 7: BreedGoal
            goal_selector.add_goal(7, BreedGoal::new(1.0));
            // 8: WaterAvoidingRandomStrollGoal
            goal_selector.add_goal(8, Box::new(WanderAroundGoal::water_avoiding(1.0)));
            // 9: BegGoal
            goal_selector.add_goal(9, BegGoal::new(8.0));
            // 10: LookAtPlayer & RandomLookAround
            goal_selector.add_goal(
                10,
                LookAtEntityGoal::with_default(mob_weak, &EntityType::PLAYER, 8.0),
            );
            goal_selector.add_goal(10, Box::new(RandomLookAroundGoal::default()));
        };

        {
            let target_selector = &mob_arc.mob_entity.target_selector;

            // Target selector (matching Vanilla registerGoals):
            // 1: OwnerHurtByTargetGoal
            target_selector.add_goal(1, OwnerHurtByTargetGoal::new());
            // 2: OwnerHurtTargetGoal
            target_selector.add_goal(2, OwnerHurtTargetGoal::new());
            // 3: HurtByTargetGoal (RevengeGoal)
            target_selector.add_goal(3, Box::new(RevengeGoal::new(true).alerting_others()));
            hunting::apply(target_selector, &mob_arc.mob_entity, WOLF_HUNTS);
            target_selector.add_goal(8, ResetUniversalAngerGoal::new(true));
        };

        mob_arc
    }

    fn variant_name(&self) -> String {
        let variant_id = u32::from(self.variant.load(Ordering::Relaxed));
        self.resolve_dynamic_entry_id("minecraft:wolf_variant", variant_id, |id| {
            WolfVariant::all()
                .get(id as usize)
                .map_or("minecraft:pale", WolfVariant::asset_id)
                .to_string()
        })
    }

    fn sound_variant_name(&self) -> String {
        let sound_variant_id = u32::from(self.sound_variant.load(Ordering::Relaxed));
        self.resolve_dynamic_entry_id("minecraft:wolf_sound_variant", sound_variant_id, |id| {
            let sound_variant = WolfSoundVariant::from_id(id as u8).unwrap_or_default();
            format!("minecraft:{}", sound_variant.to_name())
        })
    }

    fn sound_variant(&self) -> WolfSoundVariant {
        WolfSoundVariant::from_id(self.sound_variant.load(Ordering::Relaxed)).unwrap_or_default()
    }

    fn random_sound_variant(&self) -> WolfSoundVariant {
        let variants = WolfSoundVariant::all();
        variants[self.get_random().random_range(0..variants.len())]
    }

    fn body_armor(&self) -> ItemStack {
        self.mob_entity
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&EquipmentSlot::BODY)
    }

    fn can_armor_absorb(armor: &ItemStack, damage_type: DamageType) -> bool {
        armor.get_item() == &Item::WOLF_ARMOR
            && !damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_WOLF_ARMOR)
    }

    fn interact_with_armor(&self, player: &Arc<Player>, stack: &mut ItemStack) -> bool {
        const ARMOR_REPAIR_UNIT: f32 = 0.125;
        let living = &self.mob_entity.living_entity;
        let mut equipment = living
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(armor) = equipment
            .equipment
            .get_mut(&EquipmentSlot::BODY)
            .filter(|armor| {
                !armor.is_empty() && self.is_equippable_in_slot(armor, &EquipmentSlot::BODY)
            })
        else {
            drop(equipment);
            if !self.is_baby() && self.is_equippable_in_slot(stack, &EquipmentSlot::BODY) {
                self.equip_body_armor(player, stack);
                return true;
            }
            return false;
        };
        if !self.is_in_sitting_pose()
            || armor.get_damage() <= 0
            || !armor.is_valid_repair_item(stack)
        {
            return false;
        }
        let Some(max_damage) = armor.get_max_damage() else {
            return false;
        };
        stack.decrement_unless_creative(player.gamemode.load(), 1);
        armor.repair_item((max_damage as f32 * ARMOR_REPAIR_UNIT) as i32);
        let repaired = armor.clone();
        drop(equipment);
        self.play_entity_sound(Sound::ItemWolfArmorRepair, 1.0, 1.0);
        living.send_equipment_changes(&[(EquipmentSlot::BODY, repaired)]);
        true
    }

    fn stop_and_forget_target(&self) {
        self.mob_entity
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stop();
        self.set_mob_target(None, TargetReason::ForgotTarget);
    }
}

impl AgeableMob for WolfEntity {
    fn get_ageable_data(&self) -> &crate::entity::ageable::AgeableData {
        &self.ageable_data
    }
}

impl Animal for WolfEntity {
    fn is_food(&self, item_stack: &ItemStack) -> bool {
        item_stack
            .get_item()
            .has_tag(&tag::Item::MINECRAFT_WOLF_FOOD)
    }

    fn can_mate(&self, partner: &dyn EntityBase) -> bool {
        self.is_tame()
            && self.is_in_love()
            && partner
                .cast_any()
                .downcast_ref::<Self>()
                .is_some_and(|other| {
                    !std::ptr::eq(self, other)
                        && other.is_tame()
                        && !other.is_in_sitting_pose()
                        && other.is_in_love()
                })
    }

    fn get_breed_offspring(&self, partner: &dyn EntityBase) -> Arc<dyn EntityBase> {
        let entity = self.get_entity();
        let world = entity.world.load_full();
        let baby = Self::new(Entity::new(
            world.clone(),
            entity.pos.load(),
            &EntityType::WOLF,
        ));
        if let Some(other) = partner.cast_any().downcast_ref::<Self>() {
            let parent = if self.get_random().random() {
                self
            } else {
                other
            };
            baby.set_variant_id(parent.variant.load(Ordering::Relaxed));
            if self.is_tame() {
                baby.set_owner(self.get_owner());
                baby.set_tame(true);
                let color = get_mixed_color(
                    &world,
                    DyeColor::from(self.get_collar_color()),
                    DyeColor::from(other.get_collar_color()),
                );
                baby.set_collar_color(color.id());
            }
            baby.set_sound_variant(self.random_sound_variant());
        }
        baby
    }
}

impl TamableAnimal for WolfEntity {
    fn apply_taming_side_effects(&self) {
        const TAME_HEALTH: f32 = 40.0;
        const START_HEALTH: f32 = 8.0;
        let living = &self.mob_entity.living_entity;
        if self.is_tame() {
            living.set_max_health(TAME_HEALTH);
            living.set_health(TAME_HEALTH);
        } else {
            living.set_attribute_base(
                &pumpkin_data::attributes::Attributes::MAX_HEALTH,
                f64::from(START_HEALTH),
            );
        }
    }

    fn get_tamable_data(&self) -> &TamableData {
        &self.tamable_data
    }
}

impl NeutralMob for WolfEntity {
    fn set_anger_end_time(&self, end_time: i64) {
        self.neutral_data
            .anger_end_time
            .store(end_time, Ordering::Relaxed);
        self.get_entity()
            .set_synced_data(wolf::DATA_ANGER_END_TIME, end_time);
    }

    fn updates_anger_in_ai_step(&self) -> bool {
        true
    }

    fn get_neutral_data(&self) -> &NeutralData {
        &self.neutral_data
    }
}

impl Mob for WolfEntity {
    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        let variant = if let Some(SpawnGroupData::WolfPack(variant)) = group_data {
            variant
        } else {
            let biome = match reason {
                EntitySpawnReason::ChunkGeneration(biome) => biome,
                _ => world.get_biome(&self.get_entity().block_pos.load()),
            };
            WolfVariant::select_for_biome(biome.registry_id)
        };
        self.set_variant(variant);
        self.set_sound_variant(self.random_sound_variant());
        self.mob_entity.finalize_spawn_base();
        Some(SpawnGroupData::WolfPack(variant))
    }

    fn finalize_spawn_in_biome(&self, biome: &'static pumpkin_data::chunk::Biome) {
        self.set_variant(WolfVariant::select_for_biome(biome.registry_id));
    }

    fn get_max_look_pitch_change(&self) -> f32 {
        if self.is_in_sitting_pose() {
            20.0
        } else {
            40.0
        }
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        let sounds = self.sound_variant();
        let baby = self.is_baby();
        Some(if self.is_angry() {
            sounds.growl_sound(baby)
        } else if self.get_random().random_range(0..3) == 0 {
            if self.is_tame() && self.mob_entity.living_entity.health.load() < 20.0 {
                sounds.whine_sound(baby)
            } else {
                sounds.pant_sound(baby)
            }
        } else {
            sounds.ambient_sound(baby)
        })
    }

    fn mob_ai_step(&self) {
        let entity = self.get_entity();
        if matches!(self.wetness.load(), Wetness::Wet)
            && self.is_navigator_idle()
            && entity.on_ground.load(Ordering::Relaxed)
        {
            self.wetness.store(Wetness::Shaking(0.0));
            entity.world.load().send_entity_status(
                entity,
                EntityStatus::ShakeWetness,
                ActorEventID::ShakeWetness,
            );
        }
        self.update_persistent_anger();
    }

    fn on_die(&self, _source: Option<&dyn EntityBase>) {
        self.wetness.store(Wetness::Dry);
    }

    fn post_tick(&self) {
        if !self.mob_entity.living_entity.is_alive() {
            return;
        }
        let entity = self.get_entity();
        if entity.is_in_water_or_rain() {
            if matches!(self.wetness.swap(Wetness::Wet), Wetness::Shaking(_)) {
                entity.world.load().send_entity_status(
                    entity,
                    EntityStatus::CancelShakeWetness,
                    ActorEventID::ShakeWetnessStop,
                );
            }
        } else if let Wetness::Shaking(anim) = self.wetness.load() {
            if anim == 0.0 {
                let mut random = self.get_random();
                let pitch = (random.random::<f32>() - random.random::<f32>()) * 0.2 + 1.0;
                self.play_entity_sound(Sound::EntityWolfShake, self.sound_volume(), pitch);
                entity.emit_own_game_event(self, GameEvent::EntityAction);
            }
            self.wetness.store(if anim >= 2.0 {
                Wetness::Dry
            } else {
                Wetness::Shaking(anim + 0.05)
            });
        }
    }

    fn can_be_leashed(&self) -> bool {
        !self.is_angry()
    }

    fn on_damage_attempt(&self, _damage_type: DamageType, _source: Option<&dyn EntityBase>) {
        self.order_to_sit(false);
    }

    fn mob_hurt_gear_slots(&self, gear: GearDamage) -> &'static [EquipmentSlot] {
        match gear {
            GearDamage::Armor => &[EquipmentSlot::BODY],
            GearDamage::Helmet => &[],
        }
    }

    fn actually_hurt(
        &self,
        caller: &dyn EntityBase,
        damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
        damage: f32,
    ) {
        let living = &self.mob_entity.living_entity;
        let mut armor = self.body_armor();
        if !Self::can_armor_absorb(&armor, damage_type) {
            self.mob_entity.reset_love_ticks();
            living.actually_hurt(caller, damage_type, source, cause, damage);
            return;
        }
        let entity = self.get_entity();
        let world = entity.world.load();
        let before = Crackiness::WOLF_ARMOR.by_damage(&armor);
        living.damage_equipped_item_matching(
            &world,
            &EquipmentSlot::BODY,
            &mut armor,
            damage.ceil() as i32,
        );
        if before != Crackiness::WOLF_ARMOR.by_damage(&armor) {
            self.play_entity_sound(Sound::ItemWolfArmorCrack, 1.0, 1.0);
            world.spawn_item_particle(
                entity.pos.load() + Vector3::new(0.0, 1.0, 0.0),
                Vector3::new(0.2, 0.1, 0.2),
                0.1,
                20,
                &ItemStack::new(1, &Item::ARMADILLO_SCUTE),
            );
        }
    }

    fn can_shear_equipment(&self, player: &Player) -> bool {
        self.is_owned_by(&player.gameprofile.id)
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(self.sound_variant().step_sound(self.is_baby()), 0.15, 1.0);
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

    fn as_neutral(&self) -> Option<&dyn NeutralMob> {
        Some(self)
    }

    fn mob_metadata(&self) -> Option<crate::entity::mob::MobMetadata> {
        let mut meta = crate::entity::mob::MobMetadata::new();
        if self.is_baby() {
            meta = meta.baby(true);
        }
        if self.is_tame() {
            meta = meta.tamed(true);
        }
        if self.is_in_sitting_pose() {
            meta = meta.sitting(true);
        }
        if self.is_angry() {
            meta = meta.angry(true);
        }
        meta = meta.collar_color(
            wolf::COLLAR_COLOR,
            DyeColor::from(self.collar_color.load(Ordering::Relaxed)),
        );
        Some(meta)
    }

    fn can_attack_with_owner(&self, target: &dyn EntityBase, owner: &dyn EntityBase) -> bool {
        let target_entity = target.get_entity();
        let target_type = target_entity.entity_type;
        if *target_type == EntityType::CREEPER
            || *target_type == EntityType::GHAST
            || *target_type == EntityType::ARMOR_STAND
        {
            return false;
        }

        if *target_type == EntityType::WOLF {
            return !target
                .get_mob()
                .and_then(Mob::as_tamable)
                .is_some_and(|wolf| {
                    wolf.is_tame() && wolf.is_owned_by(&owner.get_entity().entity_uuid)
                });
        }

        if *target_type == EntityType::PLAYER {
            if let Some(owner_player) = owner.get_player()
                && let Some(target_player) = target.get_player()
            {
                if owner_player.gameprofile.id == target_player.gameprofile.id {
                    return false;
                }
                let world = target_player.world();
                if !world.level_info.load().game_rules.pvp || !owner.do_teams_allow_damage(target) {
                    return false;
                }
            }
            return true;
        }

        !target.get_mob().is_some_and(Mob::is_tamed)
    }

    fn mob_get_component(&self, component: DataComponent) -> Option<Box<dyn DataComponentImpl>> {
        match component {
            DataComponent::WolfVariant => Some(Box::new(WolfVariantImpl {
                value: self.variant_name().into(),
            })),
            DataComponent::WolfSoundVariant => Some(Box::new(WolfSoundVariantImpl {
                value: self.sound_variant_name().into(),
            })),
            DataComponent::WolfCollar => Some(Box::new(WolfCollarImpl {
                value: DyeColor::from(self.get_collar_color()).name().into(),
            })),
            _ => None,
        }
    }

    fn mob_apply_implicit_component(&self, component: DataComponent, value: &str) {
        match component {
            DataComponent::WolfVariant => self.mob_set_variant_name(value),
            DataComponent::WolfSoundVariant => self.mob_set_sound_variant_name(value),
            DataComponent::WolfCollar => {
                if let Some(color) =
                    DyeColor::by_name(value.strip_prefix("minecraft:").unwrap_or(value))
                {
                    self.set_collar_color(color.id());
                }
            }
            _ => {}
        }
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_string("variant", self.variant_name());
        nbt.put_string("sound_variant", self.sound_variant_name());
        nbt.put_byte(
            "CollarColor",
            self.collar_color.load(Ordering::Relaxed) as i8,
        );
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        if let Some(name) = nbt.get_string("variant") {
            self.mob_set_variant_name(name);
        }
        if let Some(name) = nbt.get_string("sound_variant") {
            self.mob_set_sound_variant_name(name);
        }
        let collar = nbt
            .get_numeric_byte("CollarColor")
            .map_or(DyeColor::Red, |id| DyeColor::by_id_or_white(i32::from(id)));
        self.set_collar_color(collar.id());
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn as_custom_sound(&self) -> Option<&dyn CustomSound> {
        Some(self)
    }

    fn mob_set_variant_name(&self, name: &str) {
        if let Some(id) = self.resolve_dynamic_raw_id("minecraft:wolf_variant", name, |n| {
            WolfVariant::from_name(n).map(|v| u32::from(v.id()))
        }) {
            self.set_variant_id(id as u8);
        }
    }

    fn mob_set_sound_variant_name(&self, name: &str) {
        if let Some(id) = self.resolve_dynamic_raw_id("minecraft:wolf_sound_variant", name, |n| {
            WolfSoundVariant::from_name(n).map(|v| v as u32)
        }) {
            self.set_sound_variant_id(id as u8);
        }
    }

    fn mob_init_data_tracker(&self) {
        let entity = self.get_entity();
        entity.set_synced_data(wolf::BABY_ID, self.is_baby());
        entity.set_synced_data(wolf::AGE_LOCKED, self.is_age_locked());
        entity.set_synced_data(wolf::DATA_ANGER_END_TIME, self.get_anger_end_time());
        entity.set_synced_data(wolf::TAMEABLE_FLAGS, self.tame_flags());
        entity.set_synced_data(
            wolf::COLLAR_COLOR,
            VarInt(self.collar_color.load(Ordering::Relaxed) as i32),
        );
        entity.set_synced_data(
            wolf::WOLF_VARIANT_ID,
            VarInt(self.variant.load(Ordering::Relaxed) as i32),
        );
        entity.set_synced_data(
            wolf::DATA_SOUND_VARIANT_ID,
            VarInt(self.sound_variant.load(Ordering::Relaxed) as i32),
        );
        entity.set_synced_data(wolf::OWNER_UUID, self.get_owner());
    }

    fn mob_interact_with_hand(
        &self,
        player: &Arc<Player>,
        stack: &mut ItemStack,
        hand: pumpkin_util::Hand,
    ) -> Option<bool> {
        self.mob_hand_interaction(player, stack, hand)
            .map(|result| result != EntityInteraction::Failed)
    }

    fn mob_hand_interaction(
        &self,
        player: &Arc<Player>,
        stack: &mut ItemStack,
        _hand: pumpkin_util::Hand,
    ) -> Option<EntityInteraction> {
        // The generic fallback counts consumed damageable items as broken.
        let result = self.interact_with_owner_or_item(player, stack);
        Some(if result == EntityInteraction::Failed {
            self.ageable_interact(player, stack).into()
        } else {
            result
        })
    }

    fn mob_interact(&self, player: &Arc<Player>, item_stack: &mut ItemStack) -> bool {
        self.interact_with_owner_or_item(player, item_stack) != EntityInteraction::Failed
    }
}

impl WolfEntity {
    fn interact_with_owner_or_item(
        &self,
        player: &Arc<Player>,
        item_stack: &mut ItemStack,
    ) -> EntityInteraction {
        let item = item_stack.get_item();
        if self.is_tame() {
            if self.is_food(item_stack) && self.mob_entity.living_entity.can_heal_naturally() {
                self.feed(player, item_stack, 2.0, 2.0);
                return EntityInteraction::WithItem;
            }

            if self.is_owned_by(&player.gameprofile.id) {
                // Let the spawn egg create offspring before handling the sit command.
                if entity_from_egg(item.id).is_some()
                    && entity_type_from_spawn_egg_stack(item_stack) == Some(&EntityType::WOLF)
                {
                    return EntityInteraction::Failed;
                }
                if item.has_tag(&tag::Item::MINECRAFT_WOLF_COLLAR_DYES) {
                    if let Some(dye) = item_stack
                        .get_data_component::<pumpkin_data::data_component_impl::DyeImpl>()
                        && dye.color.id() != self.get_collar_color()
                    {
                        let entity = self.get_entity();
                        entity.world.load().play_sound_expect(
                            player,
                            pumpkin_data::sound::Sound::ItemDyeUse,
                            pumpkin_data::sound::SoundCategory::Players,
                            &entity.pos.load(),
                        );
                        self.set_collar_color(dye.color.id());
                        item_stack.decrement_unless_creative(player.gamemode.load(), 1);
                        return EntityInteraction::WithItem;
                    }
                } else if self.interact_with_armor(player, item_stack) {
                    return EntityInteraction::WithItem;
                }

                if self.animal_interact(player, item_stack)
                    || self.ageable_interact(player, item_stack)
                {
                    return EntityInteraction::WithItem;
                }
                if self.order_to_sit(!self.is_ordered_to_sit()) {
                    self.mob_entity
                        .living_entity
                        .jumping
                        .store(false, Ordering::Relaxed);
                    self.stop_and_forget_target();
                }
                return EntityInteraction::WithoutItem;
            }
        } else if item == &Item::BONE && !self.is_angry() {
            item_stack.decrement_unless_creative(player.gamemode.load(), 1);
            if self.get_random().random_range(0..3) == 0 && self.approve_taming(player) {
                TamableAnimal::tame(self, player.gameprofile.id);
                self.stop_and_forget_target();
                self.set_ordered_to_sit(true);
                self.spawn_taming_particles(true);
            } else {
                self.spawn_taming_particles(false);
            }
            return EntityInteraction::WithItem;
        }

        self.animal_interact(player, item_stack).into()
    }
}

impl CustomSound for WolfEntity {
    fn sound_volume(&self) -> f32 {
        0.4
    }

    fn death_sound(&self) -> Option<Sound> {
        Some(self.sound_variant().death_sound(self.is_baby()))
    }

    fn hurt_sound_for_damage(&self, damage_type: DamageType) -> Option<Sound> {
        if Self::can_armor_absorb(&self.body_armor(), damage_type) {
            Some(Sound::ItemWolfArmorDamage)
        } else {
            self.hurt_sound()
        }
    }

    fn hurt_sound(&self) -> Option<Sound> {
        Some(self.sound_variant().hurt_sound(self.is_baby()))
    }
}

impl WolfEntity {
    pub fn get_collar_color(&self) -> u8 {
        self.collar_color.load(Ordering::Relaxed)
    }

    pub fn set_collar_color(&self, color: u8) {
        self.collar_color.store(color, Ordering::Relaxed);
        let entity = self.get_entity();
        entity.set_synced_data(wolf::COLLAR_COLOR, VarInt(color as i32));
    }

    pub fn set_variant(&self, variant: WolfVariant) {
        self.set_variant_id(variant.id());
    }

    pub fn set_variant_id(&self, raw_id: u8) {
        self.variant.store(raw_id, Ordering::Relaxed);
        let entity = self.get_entity();
        entity.set_synced_data(wolf::WOLF_VARIANT_ID, VarInt(i32::from(raw_id)));
    }

    pub fn set_sound_variant(&self, sound_variant: WolfSoundVariant) {
        self.set_sound_variant_id(sound_variant as u8);
    }

    pub fn set_sound_variant_id(&self, raw_id: u8) {
        self.sound_variant.store(raw_id, Ordering::Relaxed);
        let entity = self.get_entity();
        entity.set_synced_data(wolf::DATA_SOUND_VARIANT_ID, VarInt(i32::from(raw_id)));
    }
}
