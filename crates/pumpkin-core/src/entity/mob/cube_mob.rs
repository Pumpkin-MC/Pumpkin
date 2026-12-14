use crate::plugin::api::events::entity::{AttributeCause, AttributeMobCause};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Weak};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::damage::DamageType;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::EntityType;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::tracked_data;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::boundingbox::EntityDimensions;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

use crate::enchantment::EnchantmentHelper;
use crate::entity::{
    EntityBase,
    ageable::DEFAULT_BABY_SPAWN_CHANCE,
    ai::behavior::hunting::{self, Hunt},
    ai::control::{Control, MoveControlTrait, move_control::MoveControl},
    ai::goal::{Goal, to_goal_ticks},
    ai::target_match::TargetMatch,
    mob::{Mob, MobEntity, conversion, equipment::RegionalDifficulty, spawn::SpawnGroupData},
    push_entity,
};
use crate::plugin::api::events::entity::slime_split::SlimeSplitEvent;
use crate::world::World;

const MIN_SIZE: i32 = 1;
const MAX_SIZE: i32 = 127;

/// Targets of slimes and magma cubes.
const HOSTILE_CUBE_HUNTS: &[Hunt] = &[
    Hunt::new(1, TargetMatch::Type(&EntityType::PLAYER), true)
        .matching(hunting::within_four_blocks_height),
    Hunt::new(3, TargetMatch::Type(&EntityType::IRON_GOLEM), true),
];

/// Movement and squish state shared by slimes, magma cubes and sulfur cubes.
pub struct CubeMobData {
    pub jump_delay: AtomicI32,
    pub target_yaw: AtomicCell<f32>,
    pub is_aggressive: AtomicBool,
    pub was_on_ground: AtomicBool,
    pub squish: AtomicCell<f32>,
    pub target_squish: AtomicCell<f32>,
    pub o_squish: AtomicCell<f32>,
    pub speed_modifier: AtomicCell<Option<f64>>,
}

impl Default for CubeMobData {
    fn default() -> Self {
        Self {
            jump_delay: AtomicI32::new(0),
            target_yaw: AtomicCell::new(0.0),
            is_aggressive: AtomicBool::new(false),
            was_on_ground: AtomicBool::new(false),
            squish: AtomicCell::new(0.0),
            target_squish: AtomicCell::new(0.0),
            o_squish: AtomicCell::new(0.0),
            speed_modifier: AtomicCell::new(None),
        }
    }
}

/// A cube mob that moves by jumping toward a chosen yaw.
pub trait CubeMob: Mob {
    fn cube_data(&self) -> &CubeMobData;
    fn get_jump_sound(&self) -> Sound;
    fn get_squish_sound(&self) -> Sound;
    fn set_size(&self, size: i32, update_health: bool);

    fn get_size(&self) -> i32 {
        self.get_entity().data.load(Ordering::Relaxed)
    }

    fn is_tiny(&self) -> bool {
        self.get_size() <= 1
    }

    fn set_cube_mob_health(&self, actual_size: i32) {
        self.get_mob_entity().living_entity.set_attribute_base(
            &Attributes::MAX_HEALTH,
            f64::from(actual_size * actual_size),
            AttributeCause::Mob(AttributeMobCause::Behavior),
        );
    }

    fn can_deal_damage(&self) -> bool {
        !self.is_tiny() && self.is_effective_ai()
    }

    fn get_attack_damage(&self) -> f32 {
        self.get_mob_entity()
            .living_entity
            .get_attribute_value(&Attributes::ATTACK_DAMAGE) as f32
    }

    fn get_split_count(&self) -> i32 {
        2 + self.get_random().random_range(0..3)
    }

    fn set_up_split_cube(&self, cube: &dyn CubeMob, half_size: i32, xd: f32, zd: f32) {
        set_up_split_cube(self.get_mob_entity(), cube, half_size, xd, zd);
    }

    fn cube_sound_category(&self) -> SoundCategory {
        SoundCategory::Hostile
    }

    fn do_play_jump_sound(&self) -> bool {
        self.get_size() > 0
    }

    fn get_sound_volume(&self) -> f32 {
        0.4 * self.get_size() as f32
    }

    fn get_sound_pitch(&self) -> f32 {
        let pitch_adjuster = if self.is_tiny() { 1.4 } else { 0.8 };
        let mut random = self.get_random();
        ((random.random::<f32>() - random.random::<f32>()) * 0.2 + 1.0) * pitch_adjuster
    }

    fn size_jump_boost_power(&self) -> f32 {
        0.0
    }

    fn get_jump_delay(&self) -> i32 {
        self.get_random().random_range(0..20) + 10
    }

    /// How much of the target squish is left after a tick.
    fn squish_decay(&self) -> f32 {
        0.6
    }
}

/// Registers the move control, goals and targets shared by slimes and magma cubes.
pub fn register_hostile_cube_goals<T: CubeMob + 'static>(cube: &Arc<T>) {
    let cube: Arc<dyn CubeMob> = cube.clone();
    let weak = Arc::downgrade(&cube);
    let mob_entity = cube.get_mob_entity();
    *mob_entity
        .move_control
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Box::new(CubeMobMoveControl::new(weak.clone()));

    let goals = &mob_entity.goals_selector;
    goals.add_goal(1, Box::new(CubeMobFloatGoal::new(weak.clone())));
    goals.add_goal(2, Box::new(CubeMobAttackGoal::new(weak.clone())));
    goals.add_goal(4, Box::new(CubeMobRandomDirectionGoal::new(weak.clone())));
    goals.add_goal(5, Box::new(CubeMobKeepOnJumpingGoal::new(weak)));
    hunting::apply(&mob_entity.target_selector, mob_entity, HOSTILE_CUBE_HUNTS);
}

/// Vanilla `AbstractCubeMob.setSize`, which the species extend. Returns the clamped size.
pub fn set_cube_mob_size(cube: &dyn CubeMob, size: i32, update_health: bool) -> i32 {
    let actual_size = size.clamp(MIN_SIZE, MAX_SIZE);
    let living = &cube.get_mob_entity().living_entity;
    let entity = &living.entity;

    let changed = entity.data.swap(actual_size, Ordering::Relaxed) != actual_size;
    entity.set_synced_data(tracked_data::abstract_cube_mob::ID_SIZE, actual_size);

    let scale = actual_size as f32;
    entity.set_default_dimensions(EntityDimensions {
        width: entity.entity_type.dimension[0] * scale,
        height: entity.entity_type.dimension[1] * scale,
        eye_height: entity.entity_type.eye_height * scale,
    });

    if changed {
        let head_yaw = entity.head_yaw.load();
        entity.yaw.store(head_yaw);
        entity.body_yaw.store(head_yaw);
        if entity.is_in_water() && cube.get_random().random_range(0..20) == 0 {
            cube.do_water_splash_effect(cube);
        }
    }

    cube.set_cube_mob_health(actual_size);
    living.set_attribute_base(
        &Attributes::MOVEMENT_SPEED,
        f64::from(0.2 + 0.1 * scale),
        AttributeCause::Mob(AttributeMobCause::Behavior),
    );
    if update_health {
        living.set_health(living.get_max_health());
    }

    if let Some(meta) = cube.mob_metadata() {
        entity.send_bedrock_actor_data(&meta.to_bedrock_actor_data());
    }
    actual_size
}

/// Reads the size. Runs before the rest of the saved data, so saved attributes and health win.
pub fn read_cube_mob_size(cube: &dyn CubeMob, nbt: &NbtCompound) {
    cube.set_size(
        nbt.get_numeric_int("Size").unwrap_or(0).wrapping_add(1),
        false,
    );
}

pub fn write_cube_mob_nbt(cube: &dyn CubeMob, nbt: &mut NbtCompound) {
    nbt.put_int("Size", cube.get_size() - 1);
    nbt.put_bool(
        "wasOnGround",
        cube.cube_data().was_on_ground.load(Ordering::Relaxed),
    );
}

pub fn read_cube_mob_nbt(cube: &dyn CubeMob, nbt: &NbtCompound) {
    cube.cube_data().was_on_ground.store(
        nbt.get_bool("wasOnGround").unwrap_or(false),
        Ordering::Relaxed,
    );
}

/// `finalize_spawn` of slimes and magma cubes: a random size of 1, 2 or 4.
pub fn finalize_hostile_cube_spawn(
    cube: &dyn CubeMob,
    world: &Arc<World>,
    group_data: Option<SpawnGroupData>,
) -> Option<SpawnGroupData> {
    // Hostile cubes join ageable groups but never roll for babies.
    let mut group_data = group_data.unwrap_or(SpawnGroupData::Ageable {
        group_size: 0,
        should_spawn_baby: false,
        baby_spawn_chance: DEFAULT_BABY_SPAWN_CHANCE,
    });
    if let SpawnGroupData::Ageable { group_size, .. } = &mut group_data {
        *group_size += 1;
    }
    let group_data = cube.default_finalize_spawn(world, Some(group_data));
    let difficulty = RegionalDifficulty::at(world, cube.get_entity().pos.load());
    let mut random = cube.get_random();
    let mut size_scale = random.random_range(0..3);
    if size_scale < 2 && random.random::<f32>() < 0.5 * difficulty.special_multiplier {
        size_scale += 1;
    }
    cube.set_size(1 << size_scale, true);
    group_data
}

pub fn player_touch(cube: &dyn CubeMob, player: &dyn EntityBase) {
    if cube.can_deal_damage() {
        deal_damage(cube, player);
    }
}

pub fn push(cube: &dyn CubeMob, entity: &dyn EntityBase) {
    push_entity(cube, entity);
    if entity.get_entity().entity_type == &EntityType::IRON_GOLEM && cube.can_deal_damage() {
        deal_damage(cube, entity);
    }
}

fn deal_damage(cube: &dyn CubeMob, target: &dyn EntityBase) {
    let mob_entity = cube.get_mob_entity();
    let living = &mob_entity.living_entity;
    let attacker: &dyn EntityBase = cube;
    if !living.is_alive()
        || !attacker.do_teams_allow_damage(target)
        || !mob_entity.is_in_attack_range(target)
        || !living.entity.has_line_of_sight(target.get_entity())
    {
        return;
    }
    if target.damage_with_context(
        target,
        cube.get_attack_damage(),
        DamageType::MOB_ATTACK,
        None,
        Some(attacker),
        Some(attacker),
    ) {
        let mut random = cube.get_random();
        living.make_sound(
            Sound::EntitySlimeAttack,
            cube.cube_sound_category(),
            1.0,
            (random.random::<f32>() - random.random::<f32>()) * 0.2 + 1.0,
        );
        EnchantmentHelper::on_post_attack(
            attacker,
            target,
            &living.held_item(attacker),
            DamageType::MOB_ATTACK,
        );
    }
}

/// Splits a dying cube into smaller ones. Runs before the cube leaves the world, like vanilla.
pub fn split_on_removal(cube: &dyn CubeMob) {
    let living = &cube.get_mob_entity().living_entity;
    let entity = &living.entity;
    if entity
        .removal_reason
        .load()
        .is_some_and(|reason| !reason.should_destroy())
    {
        return;
    }
    let size = cube.get_size();
    if size <= 1 || living.health.load() > 0.0 {
        return;
    }
    let mut count = cube.get_split_count();
    if count <= 0 {
        return;
    }
    if let Some(server) = entity.world.load().server.upgrade() {
        let event = server.plugin_manager.fire_blocking(
            &server,
            SlimeSplitEvent {
                entity_id: entity.entity_id,
                count,
                cancelled: false,
            },
        );
        if event.cancelled || event.count <= 0 {
            return;
        }
        count = event.count;
    }

    // World::discard_entity handles passenger dismounts once, even if a plugin vetoes them.
    if entity.is_leashed() {
        entity.drop_leash();
    }
    let team = cube.get_team_name();
    let half_size = size / 2;
    let xz_offset = entity.entity_dimension.load().width / 2.0;
    for i in 0..count {
        let xd = ((i % 2) as f32 - 0.5) * xz_offset;
        let zd = ((i / 2) as f32 - 0.5) * xz_offset;
        conversion::split_on_death(cube, entity.entity_type, team.as_deref(), |child| {
            if let Some(child) = child.as_cube_mob() {
                cube.set_up_split_cube(child, half_size, xd, zd);
            }
        });
    }
}

pub fn set_up_split_cube(parent: &MobEntity, cube: &dyn CubeMob, half_size: i32, xd: f32, zd: f32) {
    cube.set_size(half_size, true);
    let pos = parent.living_entity.entity.pos.load();
    let entity = cube.get_entity();
    entity.set_pos(pos.add_raw(f64::from(xd), 0.5, f64::from(zd)));
    entity.set_rotation(cube.get_random().random::<f32>() * 360.0, 0.0);
}

/// Unlike other mobs, cubes always get exactly the jump power as vertical speed.
pub fn jump_from_ground(cube: &dyn CubeMob) {
    let living = &cube.get_mob_entity().living_entity;
    let entity = &living.entity;
    let mut velocity = entity.velocity.load();
    velocity.y = f64::from(living.get_jump_velocity(1.0) as f32 + cube.size_jump_boost_power());
    entity.velocity.store(velocity);
    entity.velocity_dirty.store(true, Ordering::SeqCst);
}

/// The squish and landing sound part of the tick, which runs after the living entity tick.
pub fn tick_cube_mob(cube: &dyn CubeMob) {
    let data = cube.cube_data();
    let entity = cube.get_entity();

    data.o_squish.store(data.squish.load());
    data.squish
        .store(data.squish.load() + (data.target_squish.load() - data.squish.load()) * 0.5);

    let on_ground = entity.on_ground.load(Ordering::Relaxed);
    let was_on_ground = data.was_on_ground.load(Ordering::Relaxed);

    if on_ground && !was_on_ground {
        let mut random = cube.get_random();
        cube.get_mob_entity().living_entity.make_sound(
            cube.get_squish_sound(),
            cube.cube_sound_category(),
            cube.get_sound_volume(),
            ((random.random::<f32>() - random.random::<f32>()) * 0.2 + 1.0) / 0.8,
        );

        data.target_squish.store(-0.5);
    } else if !on_ground && was_on_ground {
        data.target_squish.store(1.0);
    }

    data.was_on_ground.store(on_ground, Ordering::Relaxed);
    data.target_squish
        .store(data.target_squish.load() * cube.squish_decay());
}

pub struct CubeMobMoveControl {
    cube: Weak<dyn CubeMob>,
}

impl CubeMobMoveControl {
    #[must_use]
    pub const fn new(cube: Weak<dyn CubeMob>) -> Self {
        Self { cube }
    }
}

impl Control for CubeMobMoveControl {}

impl MoveControlTrait for CubeMobMoveControl {
    fn set_wanted_position(&mut self, _x: f64, _y: f64, _z: f64, speed_modifier: f64) {
        if let Some(cube) = self.cube.upgrade() {
            cube.cube_data().speed_modifier.store(Some(speed_modifier));
        }
    }

    fn strafe(&mut self, _forward: f32, _right: f32) {
        if let Some(cube) = self.cube.upgrade() {
            cube.cube_data().speed_modifier.store(None);
        }
    }

    fn has_wanted(&self) -> bool {
        self.cube
            .upgrade()
            .is_some_and(|cube| cube.cube_data().speed_modifier.load().is_some())
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(cube) = self.cube.upgrade() else {
            return;
        };
        let data = cube.cube_data();
        let mob_entity = mob.get_mob_entity();
        let living_entity = &mob_entity.living_entity;
        let entity = &living_entity.entity;

        let current_yaw = entity.yaw.load();
        let new_yaw =
            MoveControl::rotlerp(current_yaw, data.target_yaw.load(), MoveControl::MAX_TURN);
        entity.yaw.store(new_yaw);
        entity.head_yaw.store(new_yaw);
        entity.body_yaw.store(new_yaw);

        let Some(speed_modifier) = data.speed_modifier.take() else {
            let input = living_entity.movement_input.load();
            living_entity
                .movement_input
                .store(Vector3::new(input.x, input.y, 0.0));
            return;
        };
        mob_entity.set_speed(
            (speed_modifier * living_entity.get_attribute_value(&Attributes::MOVEMENT_SPEED))
                as f32,
        );
        if entity.on_ground.load(Ordering::Relaxed) {
            let delay = data.jump_delay.fetch_sub(1, Ordering::Relaxed);
            if delay <= 0 {
                let mut next_delay = cube.get_jump_delay();
                if data.is_aggressive.load(Ordering::Relaxed) {
                    next_delay /= 3;
                }
                data.jump_delay.store(next_delay, Ordering::Relaxed);
                mob_entity
                    .jump_control
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .jump();
                if cube.do_play_jump_sound() {
                    living_entity.make_sound(
                        cube.get_jump_sound(),
                        cube.cube_sound_category(),
                        cube.get_sound_volume(),
                        cube.get_sound_pitch(),
                    );
                }
            } else {
                mob_entity.set_speed(0.0);
                let input = living_entity.movement_input.load();
                living_entity
                    .movement_input
                    .store(Vector3::new(0.0, input.y, 0.0));
            }
        }
    }
}

pub struct CubeMobFloatGoal {
    cube: Weak<dyn CubeMob>,
}

impl CubeMobFloatGoal {
    #[must_use]
    pub fn new(cube: Weak<dyn CubeMob>) -> Self {
        if let Some(upgraded) = cube.upgrade() {
            upgraded
                .get_mob_entity()
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .set_can_float(true);
        }
        Self { cube }
    }
}

impl Goal for CubeMobFloatGoal {
    fn can_start(&mut self, _mob: &dyn Mob) -> bool {
        let Some(cube) = self.cube.upgrade() else {
            return false;
        };
        cube.get_entity().is_in_liquid()
    }

    fn tick(&mut self, _mob: &dyn Mob) {
        let Some(cube) = self.cube.upgrade() else {
            return;
        };
        if cube.get_random().random::<f32>() < 0.8 {
            cube.get_mob_entity()
                .jump_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .jump();
        }
        cube.cube_data().speed_modifier.store(Some(1.2));
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn controls(&self) -> crate::entity::ai::goal::Controls {
        crate::entity::ai::goal::Controls::JUMP | crate::entity::ai::goal::Controls::MOVE
    }
}

pub struct CubeMobAttackGoal {
    cube: Weak<dyn CubeMob>,
    grow_tired_timer: i32,
}

impl CubeMobAttackGoal {
    #[must_use]
    pub const fn new(cube: Weak<dyn CubeMob>) -> Self {
        Self {
            cube,
            grow_tired_timer: 0,
        }
    }
}

impl Goal for CubeMobAttackGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        mob.get_mob_entity()
            .get_target()
            .is_some_and(|target| mob.can_attack(target.as_ref()))
    }

    fn start(&mut self, _mob: &dyn Mob) {
        self.grow_tired_timer = to_goal_ticks(300);
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        if !self.can_start(mob) {
            return false;
        }
        self.grow_tired_timer -= 1;
        self.grow_tired_timer > 0
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(cube) = self.cube.upgrade() else {
            return;
        };
        let mob_entity = mob.get_mob_entity();
        if let Some(target) = mob_entity.get_target() {
            mob_entity.look_at_entity(target.as_ref(), 10.0, 10.0);
        }
        let data = cube.cube_data();
        data.target_yaw
            .store(mob_entity.living_entity.entity.yaw.load());
        data.is_aggressive
            .store(cube.can_deal_damage(), Ordering::Relaxed);
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn controls(&self) -> crate::entity::ai::goal::Controls {
        crate::entity::ai::goal::Controls::LOOK
    }
}

pub struct CubeMobRandomDirectionGoal {
    cube: Weak<dyn CubeMob>,
    chosen_degrees: f32,
    next_randomize_time: i32,
}

impl CubeMobRandomDirectionGoal {
    #[must_use]
    pub const fn new(cube: Weak<dyn CubeMob>) -> Self {
        Self {
            cube,
            chosen_degrees: 0.0,
            next_randomize_time: 0,
        }
    }
}

impl Goal for CubeMobRandomDirectionGoal {
    fn can_start(&mut self, _mob: &dyn Mob) -> bool {
        let Some(cube) = self.cube.upgrade() else {
            return false;
        };
        let entity = cube.get_entity();
        cube.get_mob_entity().get_target().is_none()
            && (entity.on_ground.load(Ordering::Relaxed)
                || entity.is_in_liquid()
                || cube
                    .get_mob_entity()
                    .living_entity
                    .has_effect(&StatusEffect::LEVITATION))
    }

    fn tick(&mut self, _mob: &dyn Mob) {
        let Some(cube) = self.cube.upgrade() else {
            return;
        };
        self.next_randomize_time -= 1;
        if self.next_randomize_time <= 0 {
            let mut random = cube.get_random();
            self.next_randomize_time = to_goal_ticks(40 + random.random_range(0..60));
            self.chosen_degrees = random.random_range(0..360) as f32;
        }
        let data = cube.cube_data();
        data.target_yaw.store(self.chosen_degrees);
        data.is_aggressive.store(false, Ordering::Relaxed);
    }

    fn controls(&self) -> crate::entity::ai::goal::Controls {
        crate::entity::ai::goal::Controls::LOOK
    }
}

pub struct CubeMobKeepOnJumpingGoal {
    cube: Weak<dyn CubeMob>,
}

impl CubeMobKeepOnJumpingGoal {
    #[must_use]
    pub const fn new(cube: Weak<dyn CubeMob>) -> Self {
        Self { cube }
    }
}

impl Goal for CubeMobKeepOnJumpingGoal {
    fn can_start(&mut self, _mob: &dyn Mob) -> bool {
        let Some(cube) = self.cube.upgrade() else {
            return false;
        };
        !cube.get_entity().has_vehicle()
    }

    fn tick(&mut self, _mob: &dyn Mob) {
        let Some(cube) = self.cube.upgrade() else {
            return;
        };
        cube.cube_data().speed_modifier.store(Some(1.0));
    }

    fn controls(&self) -> crate::entity::ai::goal::Controls {
        crate::entity::ai::goal::Controls::JUMP | crate::entity::ai::goal::Controls::MOVE
    }
}
