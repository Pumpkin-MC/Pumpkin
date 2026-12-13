use crate::plugin::api::events::entity::{EffectCause, EffectMobCause};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use pumpkin_data::BlockState;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::potion::Effect;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag;
use pumpkin_data::world::WorldEvent;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::Difficulty;
use pumpkin_util::math::position::BlockPos;
use rand::RngExt;

use crate::entity::ai::behavior::hunting;
use crate::entity::ai::goal::ranged_attack::{AttackInterval, RangedAttackGoal};
use crate::entity::ai::goal::wander_around::WanderAroundGoal;
use crate::entity::ai::goal::zombie_attack::ZombieAttackGoal;
use crate::entity::ai::goal::{Controls, Goal};
use crate::entity::ai::pathfinder::node::PathType;
use crate::entity::mob::equipment::RegionalDifficulty;
use crate::entity::mob::spawn::{EntitySpawnReason, SpawnGroupData};
use crate::entity::mob::zombie::{ZOMBIE_HUNTS, ZombieEntityBase};
use crate::entity::mob::{Mob, RangedAttackMob};
use crate::entity::projectile::ice_ball::IceBallEntity;
use crate::entity::{Entity, EntityBase};
use crate::world::World;

const MELEE_MODE_DISTANCE_SQR: f64 = 9.0;
const RANGED_MODE_DISTANCE_SQR: f64 = 25.0;
const MELEE_ATTACK_TICKS: i32 = 30;
const FREEZING_TICKS_ON_MELEE: i32 = 60;
const MAX_RANGED_ATTACK_DISTANCE: f32 = 16.0;

pub struct FrostbiteEntity {
    pub(super) entity: Arc<ZombieEntityBase>,
    is_ranged: AtomicBool,
}

impl FrostbiteEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let entity = ZombieEntityBase::with_behaviour_goals(entity, |_| {});
        let mut navigator = entity
            .mob_entity
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        navigator.set_pathfinding_malus(PathType::PowderSnow, 0.0);
        navigator.set_pathfinding_malus(PathType::DangerPowderSnow, 0.0);
        drop(navigator);
        let frostbite = Arc::new(Self {
            entity,
            is_ranged: AtomicBool::new(false),
        });
        let ranged_weak: Weak<dyn RangedAttackMob> = {
            let ranged_arc: Arc<dyn RangedAttackMob> = frostbite.clone();
            Arc::downgrade(&ranged_arc)
        };

        let mob_entity = &frostbite.entity.mob_entity;
        let goal_selector = &mob_entity.goals_selector;
        goal_selector.add_goal(
            1,
            Box::new(RangedZombieRangedAttackGoal {
                goal: RangedAttackGoal::new_with_intervals(
                    ranged_weak,
                    1.0,
                    AttackInterval::Dynamic(Self::ranged_attack_interval_min),
                    AttackInterval::Dynamic(Self::ranged_attack_interval_max),
                    MAX_RANGED_ATTACK_DISTANCE,
                )
                .not_stopping_when_in_range(),
            }),
        );
        goal_selector.add_goal(
            2,
            ZombieAttackGoal::with_attack_interval(1.0, false, MELEE_ATTACK_TICKS),
        );
        goal_selector.add_goal(3, Box::new(WanderAroundGoal::new(1.0)));
        mob_entity
            .target_selector
            .add_goal(1, Box::new(ZombieEntityBase::revenge_goal()));
        hunting::apply(&mob_entity.target_selector, mob_entity, ZOMBIE_HUNTS);

        frostbite
    }

    fn difficulty(mob: &dyn Mob) -> Difficulty {
        mob.get_entity().world.load().level_info.load().difficulty
    }

    fn ranged_attack_interval_min(mob: &dyn Mob) -> i32 {
        let seconds = match Self::difficulty(mob) {
            Difficulty::Peaceful | Difficulty::Normal => 1.0f32,
            Difficulty::Easy => 3.0,
            Difficulty::Hard => 0.75,
        };
        (20.0 * seconds) as i32
    }

    fn ranged_attack_interval_max(mob: &dyn Mob) -> i32 {
        let seconds = match Self::difficulty(mob) {
            Difficulty::Peaceful | Difficulty::Normal => 2.0f32,
            Difficulty::Easy => 3.0,
            Difficulty::Hard => 1.5,
        };
        (20.0 * seconds) as i32
    }

    fn main_hand_item(&self) -> ItemStack {
        self.entity
            .mob_entity
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&EquipmentSlot::MAIN_HAND)
    }

    fn should_do_ranged_attack(&self) -> bool {
        if self.main_hand_item().item != &Item::ICE_BALL {
            return false;
        }
        let mob_entity = &self.entity.mob_entity;
        let Some(target) = mob_entity.get_target() else {
            return false;
        };
        let target_entity = target.get_entity();
        if !target_entity.is_alive() {
            return false;
        }

        let living = &mob_entity.living_entity;
        let distance_sqr = living
            .entity
            .pos
            .load()
            .squared_distance_to_vec(&target_entity.pos.load());
        let max_range = f64::from(MAX_RANGED_ATTACK_DISTANCE);
        if distance_sqr > max_range * max_range {
            return false;
        }
        let range_threshold = if self.is_ranged.load(Ordering::Relaxed) {
            MELEE_MODE_DISTANCE_SQR
        } else {
            RANGED_MODE_DISTANCE_SQR
        };
        if distance_sqr >= range_threshold {
            return true;
        }
        if mob_entity.is_in_attack_range(target.as_ref()) {
            return false;
        }

        let mut navigator = mob_entity
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current_path = navigator.get_path().cloned();
        let path =
            current_path.or_else(|| navigator.create_path(living, target_entity.pos.load(), 0));
        path.is_some_and(|path| {
            path.get_target() == target_entity.block_pos.load() && !path.can_reach()
        })
    }

    fn ranged_attack_uncertainty(world: &World) -> f32 {
        (14 - world.level_info.load().difficulty as i32 * 4) as f32
    }
}

impl RangedAttackMob for FrostbiteEntity {
    fn perform_ranged_attack(&self, target: &Arc<dyn EntityBase>, _power: f32) {
        let entity = self.get_entity();
        let world = entity.world.load_full();

        let main_hand = self.main_hand_item();
        let item_stack = if main_hand.item == &Item::ICE_BALL {
            main_hand
        } else {
            ItemStack::new(1, &Item::ICE_BALL)
        };
        let projectile = IceBallEntity::new_shot(
            Entity::new(world.clone(), entity.pos.load(), &EntityType::ICE_BALL),
            entity,
        );
        projectile.set_item_stack(item_stack.copy_with_count(1));
        let mob_pos = entity.pos.load();
        let target_entity = target.get_entity();
        let target_pos = target_entity.pos.load();
        let target_height = f64::from(target_entity.entity_dimension.load().height);
        let xd = target_pos.x - mob_pos.x;
        let yd = (target_pos.y + target_height / 3.0) - projectile.get_entity().pos.load().y;
        let zd = target_pos.z - mob_pos.z;
        let distance_to_target = xd.hypot(zd);
        let trajectory_correction = projectile.thrown.gravity * 4.0;
        projectile.thrown.set_velocity(
            xd,
            distance_to_target.mul_add(trajectory_correction, yd),
            zd,
            1.6,
            f64::from(Self::ranged_attack_uncertainty(&world)),
        );
        world.spawn_entity(Arc::new(projectile));

        self.play_entity_sound(
            Sound::EntityFrostbiteThrow,
            1.0,
            0.4 / (rand::rng().random::<f32>() * 0.4 + 0.8),
        );
        self.entity.mob_entity.living_entity.swing_hand();
    }
}

impl Mob for FrostbiteEntity {
    crate::zombie_mob_hooks!(entity);

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityFrostbiteStep, 0.15, 1.0);
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        self.get_entity().entity_type.ambient_sound
    }

    fn wants_to_pick_up(
        &self,
        stack: &ItemStack,
        _brain: Option<&crate::entity::ai::brain::BrainState>,
    ) -> bool {
        super::wants_to_pick_up(self, stack)
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        self.entity
            .finalize_zombie_spawn(self, world, reason, group_data)
    }

    fn post_tick(&self) {
        self.entity.tick_drowning(
            self,
            &EntityType::ZOMBIE,
            WorldEvent::SoundFrostbiteToZombie,
        );
    }

    fn populate_default_equipment_slots(
        &self,
        _world: &Arc<World>,
        _difficulty: &RegionalDifficulty,
    ) {
        if rand::random::<f32>() > 0.75 {
            self.entity.mob_entity.set_item_slot(
                &EquipmentSlot::MAIN_HAND,
                ItemStack::new(1, &Item::ICE_BALL),
            );
        }
    }

    fn get_preferred_weapon_type(&self) -> Option<&'static tag::Tag> {
        Some(&tag::Item::MINECRAFT_FROSTBITE_PREFERRED_WEAPONS)
    }

    fn do_hurt_target(&self, target: &dyn EntityBase) -> bool {
        let hurt = self.entity.do_hurt_target(self, target);
        if hurt && let Some(living) = target.get_living_entity() {
            living.add_effect(
                Effect {
                    effect_type: &StatusEffect::FREEZING,
                    duration: FREEZING_TICKS_ON_MELEE,
                    amplifier: 0,
                    ambient: false,
                    show_particles: true,
                    show_icon: true,
                    blend: false,
                },
                EffectCause::Mob(EffectMobCause::Attack),
            );
        }
        hurt
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.entity.write_nbt(nbt);
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.entity.read_nbt(self, nbt);
    }
}

struct RangedZombieRangedAttackGoal {
    goal: RangedAttackGoal,
}

impl RangedZombieRangedAttackGoal {
    fn frostbite(mob: &dyn Mob) -> Option<&FrostbiteEntity> {
        mob.cast_any().downcast_ref::<FrostbiteEntity>()
    }

    fn should_do_ranged_attack(mob: &dyn Mob) -> bool {
        Self::frostbite(mob).is_some_and(FrostbiteEntity::should_do_ranged_attack)
    }

    fn set_ranged(mob: &dyn Mob, ranged: bool) {
        mob.get_mob_entity().set_attacking(ranged);
        if let Some(frostbite) = Self::frostbite(mob) {
            frostbite.is_ranged.store(ranged, Ordering::Relaxed);
        }
    }
}

impl Goal for RangedZombieRangedAttackGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        self.goal.can_start(mob) && Self::should_do_ranged_attack(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.goal.should_continue(mob) && Self::should_do_ranged_attack(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.goal.start(mob);
        Self::set_ranged(mob, true);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.goal.stop(mob);
        Self::set_ranged(mob, false);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.goal.tick(mob);
    }

    fn should_run_every_tick(&self) -> bool {
        self.goal.should_run_every_tick()
    }

    fn controls(&self) -> Controls {
        self.goal.controls()
    }
}
