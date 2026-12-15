use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, AtomicI32, Ordering},
};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::damage::DamageType;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::tracked_data;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::brain::memory::codec::{block_pos_from_tag, block_pos_to_tag};
use crate::entity::ai::control::move_control::Operation;
use crate::entity::ai::control::{Control, MoveControlTrait};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::ai::target_predicate::TargetPredicate;
use crate::entity::living::LivingEntity;
use crate::entity::mob::{
    Mob, MobEntity, equipment, raider,
    spawn::{EntitySpawnReason, SpawnGroupData},
};
use crate::entity::projectile::owner::EntityReference;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        Controls, Goal, look_at_entity::LookAtEntityGoal, swim::SwimGoal, to_goal_ticks,
        track_target::TrackTargetGoal,
    },
};
use crate::plugin::api::events::entity::entity_target::TargetReason;
use crate::world::World;

const FLAG_IS_CHARGING: u8 = 1;
const TICKS_PER_FLAP: i32 = 4;

const VEX_HUNTS: &[Hunt] = &[Hunt::new(3, TargetMatch::Type(&EntityType::PLAYER), true)];

pub struct VexEntity {
    pub mob_entity: MobEntity,
    is_charging: AtomicBool,
    bound_origin: AtomicCell<Option<BlockPos>>,
    has_limited_life: AtomicBool,
    limited_life_ticks: AtomicI32,
    owner: EntityReference,
}

impl VexEntity {
    #[must_use]
    pub fn new(entity: Entity) -> Arc<Self> {
        entity.set_has_no_gravity(true);

        let mob_entity = MobEntity::new(entity);
        let vex = Self {
            mob_entity,
            is_charging: AtomicBool::new(false),
            bound_origin: AtomicCell::new(None),
            has_limited_life: AtomicBool::new(false),
            limited_life_ticks: AtomicI32::new(0),
            owner: EntityReference::none(),
        };
        let mob_arc = Arc::new(vex);
        let vex_weak = Arc::downgrade(&mob_arc);
        let mob_weak: Weak<dyn Mob> = {
            let mob_dyn: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_dyn)
        };

        *mob_arc
            .mob_entity
            .move_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Box::new(VexMoveControl::new());

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;

            goal_selector.add_goal(0, Box::new(SwimGoal::default()));
            goal_selector.add_goal(4, Box::new(VexChargeAttackGoal(vex_weak.clone())));
            goal_selector.add_goal(8, Box::new(VexRandomMoveGoal(vex_weak.clone())));
            goal_selector.add_goal(
                9,
                Box::new(LookAtEntityGoal::new(
                    mob_weak.clone(),
                    &EntityType::PLAYER,
                    3.0,
                    1.0,
                    false,
                )),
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
            target_selector.add_goal(1, raider::revenge_goal());
            target_selector.add_goal(2, Box::new(VexCopyOwnerTargetGoal::new(vex_weak)));
            hunting::apply(target_selector, &mob_arc.mob_entity, VEX_HUNTS);
        };

        mob_arc
    }

    #[must_use]
    pub fn is_charging(&self) -> bool {
        self.is_charging.load(Ordering::Relaxed)
    }

    pub fn set_charging(&self, charging: bool) {
        self.is_charging.store(charging, Ordering::Relaxed);
        let flags = if charging { FLAG_IS_CHARGING } else { 0 };
        self.mob_entity
            .living_entity
            .entity
            .set_synced_data(tracked_data::vex::DATA_FLAGS_ID, flags as i8);
    }

    #[must_use]
    pub fn bound_origin(&self) -> Option<BlockPos> {
        self.bound_origin.load()
    }

    pub fn set_bound_origin(&self, pos: BlockPos) {
        self.bound_origin.store(Some(pos));
    }

    pub fn set_limited_life(&self, ticks: i32) {
        self.has_limited_life.store(true, Ordering::Relaxed);
        self.limited_life_ticks.store(ticks, Ordering::Relaxed);
    }

    #[must_use]
    pub const fn owner(&self) -> &EntityReference {
        &self.owner
    }

    pub fn set_owner(&self, owner: &Entity) {
        self.owner.set_uuid(Some(owner.entity_uuid));
    }
}

impl Mob for VexEntity {
    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        Some(Sound::EntityVexAmbient)
    }

    fn get_light_level_dependent_magic_value(&self) -> f32 {
        1.0
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        _reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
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
        self.mob_entity.set_item_slot(
            &EquipmentSlot::MAIN_HAND,
            ItemStack::new(1, &Item::IRON_SWORD),
        );
        self.mob_entity
            .set_drop_chance(&EquipmentSlot::MAIN_HAND, 0.0);
    }

    fn mob_init_data_tracker(&self) {
        self.set_charging(self.is_charging.load(Ordering::Relaxed));
    }

    fn mob_is_flapping(&self) -> bool {
        self.mob_entity
            .living_entity
            .entity
            .tick_count
            .load(Ordering::Relaxed)
            % TICKS_PER_FLAP
            == 0
    }

    fn mob_is_affected_by_blocks(&self) -> bool {
        !self.mob_entity.living_entity.entity.is_removed()
    }

    fn mob_tick(&self, caller: &dyn EntityBase) {
        let entity = &self.mob_entity.living_entity.entity;
        entity.no_physics.store(true, Ordering::Relaxed);

        if self.has_limited_life.load(Ordering::Relaxed)
            && self.limited_life_ticks.fetch_sub(1, Ordering::Relaxed) <= 1
        {
            self.limited_life_ticks.store(20, Ordering::Relaxed);
            self.mob_entity
                .living_entity
                .damage(caller, 1.0, DamageType::STARVE);
        }
    }

    fn post_tick(&self) {
        let entity = &self.mob_entity.living_entity.entity;
        entity.no_physics.store(false, Ordering::Relaxed);
        if !entity.has_no_gravity() {
            entity.set_has_no_gravity(true);
        }
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        if let Some(bound) = self.bound_origin.load() {
            nbt.put("bound_pos", block_pos_to_tag(bound));
        }
        if self.has_limited_life.load(Ordering::Relaxed) {
            nbt.put_int(
                "life_ticks",
                self.limited_life_ticks.load(Ordering::Relaxed),
            );
        }
        self.owner.write_nbt(nbt, "owner");
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.bound_origin
            .store(nbt.get("bound_pos").and_then(block_pos_from_tag));
        if let Some(life_ticks) = nbt.get_numeric_int("life_ticks") {
            self.set_limited_life(life_ticks);
        } else {
            self.has_limited_life.store(false, Ordering::Relaxed);
            self.limited_life_ticks.store(0, Ordering::Relaxed);
        }
        self.owner.read_nbt(nbt, "owner");
    }

    fn mob_remove_nbt(&self, removed: &[Box<str>]) {
        if removed.iter().any(|key| &**key == "owner") {
            self.owner.clear();
        }
    }
}

struct VexMoveControl {
    wanted: Vector3<f64>,
    speed_modifier: f64,
    operation: Operation,
}

impl VexMoveControl {
    const fn new() -> Self {
        Self {
            wanted: Vector3::new(0.0, 0.0, 0.0),
            speed_modifier: 0.0,
            operation: Operation::Wait,
        }
    }
}

impl Control for VexMoveControl {}

impl MoveControlTrait for VexMoveControl {
    fn set_wanted_position(&mut self, x: f64, y: f64, z: f64, speed_modifier: f64) {
        self.wanted = Vector3::new(x, y, z);
        self.speed_modifier = speed_modifier;
        self.operation = Operation::MoveTo;
    }

    fn has_wanted(&self) -> bool {
        self.operation == Operation::MoveTo
    }

    fn get_speed_modifier(&self) -> f64 {
        self.speed_modifier
    }

    fn get_wanted_position(&self) -> Vector3<f64> {
        self.wanted
    }

    fn set_wait(&mut self) {
        self.operation = Operation::Wait;
    }

    fn tick(&mut self, mob: &dyn Mob) {
        if self.operation != Operation::MoveTo {
            return;
        }
        let mob_entity = mob.get_mob_entity();
        let entity = &mob_entity.living_entity.entity;
        let pos = entity.pos.load();
        let delta = self.wanted - pos;
        let dist = delta.length();
        if dist < entity.bounding_box.load().get_average_side_length() {
            self.operation = Operation::Wait;
            let vel = entity.velocity.load();
            entity.velocity.store(vel.multiply(0.5, 0.5, 0.5));
        } else {
            let scale = self.speed_modifier * 0.05 / dist;
            let vel = entity.velocity.load() + delta.multiply(scale, scale, scale);
            entity.velocity.store(vel);

            let yaw = mob_entity.get_target().map_or_else(
                || -((vel.x).atan2(vel.z) as f32).to_degrees(),
                |target| {
                    let target_pos = target.get_entity().pos.load();
                    -((target_pos.x - pos.x).atan2(target_pos.z - pos.z) as f32).to_degrees()
                },
            );
            entity.yaw.store(yaw);
            entity.body_yaw.store(yaw);
        }
    }
}

fn alive_target(mob: &dyn Mob) -> Option<Arc<dyn EntityBase>> {
    mob.get_mob_entity().get_target().filter(|target| {
        target
            .get_living_entity()
            .is_some_and(LivingEntity::is_alive)
    })
}

struct VexChargeAttackGoal(Weak<VexEntity>);

impl Goal for VexChargeAttackGoal {
    fn controls(&self) -> Controls {
        Controls::MOVE
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(target) = alive_target(mob) else {
            return false;
        };
        if mob.get_mob_entity().steered().move_control().has_wanted() {
            return false;
        }
        if mob.get_random().random_range(0..to_goal_ticks(7)) != 0 {
            return false;
        }
        mob.get_entity()
            .pos
            .load()
            .squared_distance_to_vec(&target.get_entity().pos.load())
            > 4.0
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let Some(vex) = self.0.upgrade() else {
            return false;
        };
        mob.get_mob_entity().steered().move_control().has_wanted()
            && vex.is_charging()
            && alive_target(mob).is_some()
    }

    fn start(&mut self, mob: &dyn Mob) {
        let Some(vex) = self.0.upgrade() else {
            return;
        };
        if let Some(target) = alive_target(mob) {
            let eye = target.get_entity().get_eye_pos();
            mob.get_mob_entity()
                .steered()
                .move_control()
                .set_wanted_position(eye.x, eye.y, eye.z, 1.0);
        }
        vex.set_charging(true);
        mob.play_entity_sound(Sound::EntityVexCharge, 1.0, 1.0);
    }

    fn stop(&mut self, _mob: &dyn Mob) {
        if let Some(vex) = self.0.upgrade() {
            vex.set_charging(false);
        }
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(vex) = self.0.upgrade() else {
            return;
        };
        if !vex.is_charging() {
            return;
        }
        let Some(target) = alive_target(mob) else {
            return;
        };
        let entity = mob.get_entity();
        let target_entity = target.get_entity();
        if entity
            .bounding_box
            .load()
            .intersects(&target_entity.bounding_box.load())
        {
            mob.do_hurt_target(target.as_ref());
            vex.set_charging(false);
        } else if entity
            .pos
            .load()
            .squared_distance_to_vec(&target_entity.pos.load())
            < 9.0
        {
            let eye = target_entity.get_eye_pos();
            mob.get_mob_entity()
                .steered()
                .move_control()
                .set_wanted_position(eye.x, eye.y, eye.z, 1.0);
        }
    }
}

struct VexRandomMoveGoal(Weak<VexEntity>);

impl Goal for VexRandomMoveGoal {
    fn controls(&self) -> Controls {
        Controls::MOVE
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        !mob.get_mob_entity().steered().move_control().has_wanted()
            && mob.get_random().random_range(0..self.get_tick_count(7)) == 0
    }

    fn should_continue(&mut self, _mob: &dyn Mob) -> bool {
        false
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(vex) = self.0.upgrade() else {
            return;
        };
        let entity = mob.get_entity();
        let origin = vex
            .bound_origin()
            .unwrap_or_else(|| entity.block_pos.load());
        let world = entity.world.load();

        for _ in 0..3 {
            let (dx, dy, dz) = {
                let mut rng = mob.get_random();
                (
                    rng.random_range(0..15) - 7,
                    rng.random_range(0..11) - 5,
                    rng.random_range(0..15) - 7,
                )
            };
            let (Some(px), Some(py), Some(pz)) = (
                origin.0.x.checked_add(dx),
                origin.0.y.checked_add(dy),
                origin.0.z.checked_add(dz),
            ) else {
                continue;
            };
            let pos = BlockPos(Vector3::new(px, py, pz));
            if world.has_chunks_at(px, pz, px, pz) && world.get_block_state(&pos).is_air() {
                let x = f64::from(pos.0.x) + 0.5;
                let y = f64::from(pos.0.y) + 0.5;
                let z = f64::from(pos.0.z) + 0.5;
                mob.get_mob_entity()
                    .steered()
                    .move_control()
                    .set_wanted_position(x, y, z, 0.25);
                if mob.get_mob_entity().get_target().is_none() {
                    mob.get_mob_entity()
                        .look_control
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .look_at_with_range(x, y, z, 180.0, 20.0);
                }
                break;
            }
        }
    }
}

struct VexCopyOwnerTargetGoal {
    vex: Weak<VexEntity>,
    track_target_goal: TrackTargetGoal,
    copy_owner_targeting: TargetPredicate,
    target: Option<Weak<dyn EntityBase>>,
}

impl VexCopyOwnerTargetGoal {
    fn new(vex: Weak<VexEntity>) -> Self {
        let mut copy_owner_targeting = TargetPredicate::create_non_attackable();
        copy_owner_targeting.respects_visibility = false;
        copy_owner_targeting.use_distance_scaling_factor = false;
        Self {
            vex,
            track_target_goal: TrackTargetGoal::with_default(false),
            copy_owner_targeting,
            target: None,
        }
    }
}

impl Goal for VexCopyOwnerTargetGoal {
    fn controls(&self) -> Controls {
        self.track_target_goal.controls()
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(vex) = self.vex.upgrade() else {
            return false;
        };
        let world = mob.get_entity().world.load();
        let Some(owner) = vex.owner.get(&world) else {
            return false;
        };
        let Some(owner_mob) = owner.get_mob() else {
            return false;
        };
        let Some(target) = owner_mob.get_mob_entity().get_target() else {
            return false;
        };
        if !self
            .track_target_goal
            .can_track(mob, Some(target.as_ref()), &self.copy_owner_targeting)
        {
            return false;
        }
        self.target = Some(Arc::downgrade(&target));
        true
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.track_target_goal.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.track_target_goal.start_targeting(
            mob,
            self.target.as_ref().and_then(Weak::upgrade),
            TargetReason::OwnerAttackedTarget,
        );
        self.track_target_goal.start(mob);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.target = None;
        self.track_target_goal.stop(mob);
    }
}
