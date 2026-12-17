use crate::world::dragon_fight::DragonFight;
use crate::{
    enchantment::EnchantmentHelper,
    entity::{
        Entity, EntityBase,
        ai::target_predicate::TargetPredicate,
        custom_sound::CustomSound,
        decoration::end_crystal::EndCrystalEntity,
        experience_orb::ExperienceOrbEntity,
        mob::{Mob, MobEntity},
    },
};
use crossbeam::atomic::AtomicCell;
use pumpkin_data::{
    damage::DamageType,
    entity::EntityType,
    fluid::Fluid,
    game_event::GameEvent,
    sound::Sound,
    tag::{self, Taggable},
    tracked_data,
    world::WorldEvent,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::math::{
    atan2, boundingbox::BoundingBox, cos, position::BlockPos, sin, vector3::Vector3, wrap_degrees,
};
use pumpkin_world::world::BlockFlags;
use rand::RngExt;
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, AtomicI32, Ordering::Relaxed},
};
use uuid::Uuid;
pub mod flight_history;
mod parts;
mod path;
pub mod phase;
use flight_history::DragonFlightHistory;
pub use parts::EnderDragonPart;
use phase::{EnderDragonPhase, PhaseManager};

pub struct EnderDragonEntity {
    pub mob_entity: MobEntity,
    pub parts: Vec<Arc<EnderDragonPart>>,
    flight_history: Mutex<DragonFlightHistory>,
    flap_time: AtomicCell<f32>,
    o_flap_time: AtomicCell<f32>,
    in_wall: AtomicBool,
    dragon_death_time: AtomicI32,
    sitting_damage_received: AtomicCell<f32>,
    nearest_crystal: Mutex<Option<Weak<dyn EntityBase>>>,
    fight_origin: AtomicCell<BlockPos>,
    pub(crate) summoning_crystal: AtomicCell<Option<Uuid>>,
    phase_manager: PhaseManager,
    phase: AtomicCell<EnderDragonPhase>,
    yaw_rot_accel: Mutex<f32>,
}

impl EnderDragonEntity {
    pub fn new(mut entity: Entity) -> Arc<Self> {
        entity.behavior = Some(Arc::new(super::BossBehavior::EnderDragon));
        entity.no_physics.store(true, Relaxed);
        let parts = EnderDragonPart::create(&entity);
        let mob_entity = MobEntity::new(entity);
        mob_entity
            .living_entity
            .set_health(mob_entity.living_entity.get_max_health());
        Arc::new(Self {
            mob_entity,
            parts,
            flight_history: Mutex::default(),
            flap_time: AtomicCell::default(),
            o_flap_time: AtomicCell::default(),
            in_wall: AtomicBool::default(),
            dragon_death_time: AtomicI32::default(),
            sitting_damage_received: AtomicCell::default(),
            nearest_crystal: Mutex::default(),
            summoning_crystal: AtomicCell::default(),
            fight_origin: AtomicCell::new(BlockPos::new(0, 0, 0)),
            phase_manager: PhaseManager::new(),
            phase: AtomicCell::new(EnderDragonPhase::Hovering),
            yaw_rot_accel: Mutex::default(),
        })
    }

    pub fn start_fight(&self, origin: BlockPos) {
        self.fight_origin.store(origin);
        self.set_phase(EnderDragonPhase::Circling);
    }

    fn fight_origin(&self) -> BlockPos {
        self.fight_origin.load()
    }

    pub fn current_phase(&self) -> EnderDragonPhase {
        self.phase.load()
    }

    pub fn set_phase(&self, kind: EnderDragonPhase) {
        let old = self.current_phase();
        if old == kind {
            return;
        }
        self.phase_manager.get_phase(old).end(self);
        self.phase.store(kind);
        self.get_entity().set_synced_data(
            tracked_data::ender_dragon::DATA_PHASE,
            VarInt(kind.network_id()),
        );
        self.phase_manager.get_phase(kind).begin(self);
    }

    fn crystals_alive(&self) -> Option<i32> {
        let e = self.get_entity();
        let world = e.world.load();
        let fight = world
            .dragon_fight
            .as_ref()?
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (fight.dragon_uuid == Some(e.entity_uuid)).then(|| fight.alive_crystals())
    }

    fn steer_toward(&self, target: Vector3<f64>, max: f32, turn: f32) {
        let e = self.get_entity();
        let delta = target - e.pos.load();
        let horizontal = delta.horizontal_length();
        let rise = if horizontal > 0.0 {
            (delta.y / horizontal).clamp(-f64::from(max), f64::from(max))
        } else {
            delta.y
        };
        let mut velocity = e.velocity.load();
        velocity.y += rise * 0.1;
        let mut yaw = wrap_degrees(e.yaw.load());
        let angle = yaw.to_radians();
        let dir =
            Vector3::new(f64::from(sin(angle)), velocity.y, -f64::from(cos(angle))).normalize();
        let dot = ((dir.dot(&delta.normalize()) as f32 + 0.5) / 1.5).max(0.0);
        if delta.x.abs() > f64::from(1e-5f32) || delta.z.abs() > f64::from(1e-5f32) {
            let diff = wrap_degrees(180.0 - (atan2(delta.x, delta.z) as f32).to_degrees() - yaw)
                .clamp(-50.0, 50.0);
            let mut accel = self
                .yaw_rot_accel
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *accel = *accel * 0.8 + diff * turn;
            yaw += *accel * 0.1;
        }
        e.yaw.store(yaw);
        let span = (2.0 / (delta.length_squared() + 1.0)) as f32;
        let speed = f64::from(0.06 * (dot * span + (1.0 - span)));
        let heading = yaw.to_radians();
        velocity.x += f64::from(sin(heading)) * speed;
        velocity.z -= f64::from(cos(heading)) * speed;
        e.velocity.store(velocity);
        self.move_entity(
            self,
            if self.in_wall.load(Relaxed) {
                velocity * f64::from(0.8f32)
            } else {
                velocity
            },
        );
        let v = e.velocity.load();
        let slide = 0.8 + 0.15 * (v.normalize().dot(&dir) + 1.0) / 2.0;
        e.velocity.store(Vector3::new(
            v.x * slide,
            v.y * f64::from(0.91f32),
            v.z * slide,
        ));
    }

    fn check_crystals(&self) {
        let living = &self.mob_entity.living_entity;
        let e = &living.entity;
        let nearest = self
            .nearest_crystal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(Weak::upgrade);
        if let Some(crystal) = nearest {
            if crystal.get_entity().is_removed() {
                self.nearest_crystal
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
            } else if e.tick_count.load(Relaxed) % 10 == 0
                && living.health.load() < living.get_max_health()
            {
                living.set_health(living.health.load() + 1.0);
            }
        }
        if self.get_random().random_range(0..10) == 0 {
            let pos = e.pos.load();
            let crystals = e
                .world
                .load()
                .get_entities_of_type_at_box(&e.bounding_box.load().expand_all(32.0), |ty| {
                    ty == &EntityType::END_CRYSTAL
                });
            let nearest = crystals.iter().min_by(|a, b| {
                (a.get_entity().pos.load() - pos)
                    .length_squared()
                    .total_cmp(&(b.get_entity().pos.load() - pos).length_squared())
            });
            *self
                .nearest_crystal
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = nearest.map(Arc::downgrade);
        }
    }

    pub fn on_crystal_destroyed(&self, crystal: &EndCrystalEntity, cause: Option<&dyn EntityBase>) {
        let world = self.get_entity().world.load();
        let player = cause.and_then(EntityBase::get_player).map_or_else(
            || {
                let predicate = TargetPredicate::create_attackable().set_base_max_distance(64.0);
                // With no tester the targeting condition ignores its range.
                world.get_nearest_player(
                    crystal.get_entity().block_pos.load().0.to_f64(),
                    f64::INFINITY,
                    |p| predicate.test(&world, None, p.as_ref()),
                )
            },
            |player| world.get_player_by_uuid(player.get_entity().entity_uuid),
        );
        if self
            .nearest_crystal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|c| c.get_entity().entity_uuid == crystal.get_entity().entity_uuid)
        {
            self.hurt_part(
                0,
                10.0,
                if player.is_some() {
                    DamageType::PLAYER_EXPLOSION
                } else {
                    DamageType::EXPLOSION
                },
                None,
                Some(crystal),
                player.as_deref().map(|p| p as &dyn EntityBase),
            );
        }
        self.phase_manager
            .get_phase(self.current_phase())
            .on_crystal_destroyed(self, player.as_ref());
    }

    fn check_walls(&self, bb: BoundingBox) -> bool {
        let world = self.get_entity().world.load();
        let min = bb.min_block_pos().0;
        let max = bb.max_block_pos().0;
        let mut hit = false;
        let mut destroyed = false;
        for x in min.x..=max.x {
            for y in min.y..=max.y {
                for z in min.z..=max.z {
                    let pos = BlockPos::new(x, y, z);
                    let (block, state) = world.get_block_and_state_id(&pos);
                    if block.is_air() || block.has_tag(&tag::Block::MINECRAFT_DRAGON_TRANSPARENT) {
                        continue;
                    }
                    if world.level_info.load().game_rules.mob_griefing
                        && !block.has_tag(&tag::Block::MINECRAFT_DRAGON_IMMUNE)
                    {
                        let replacement = Fluid::fluid_state_of(state).1.block_state_id;
                        if replacement == state {
                            continue;
                        }
                        destroyed |= world
                            .set_block_state_if(&pos, replacement, BlockFlags::NOTIFY_ALL, |old| {
                                old == state
                            })
                            .is_some();
                    } else {
                        hit = true;
                    }
                }
            }
        }
        if destroyed {
            let mut rng = self.get_random();
            let pos = BlockPos::new(
                rng.random_range(min.x..=max.x),
                rng.random_range(min.y..=max.y),
                rng.random_range(min.z..=max.z),
            );
            world.sync_world_event(WorldEvent::ParticlesDragonBlockBreak, pos, 0);
        }
        hit
    }

    fn contact(&self, bb: BoundingBox, wing: bool) {
        let e = self.get_entity();
        let body = self.parts[2].entity.pos.load();
        for target in e.world.load().get_all_at_box(&bb) {
            let Some(living) = target.get_living_entity() else {
                continue;
            };
            let other = target.get_entity();
            if other.entity_id == e.entity_id
                || target
                    .get_player()
                    .is_some_and(|p| p.is_spectator() || p.is_creative())
            {
                continue;
            }
            if wing {
                let d = other.pos.load() - body;
                let dist = d.horizontal_length_squared().max(0.1);
                target.push_by(Vector3::new(
                    d.x / dist * 4.0,
                    f64::from(0.2f32),
                    d.z / dist * 4.0,
                ));
                if self.current_phase().is_sitting()
                    || living.get_last_hurt_by_mob_timestamp() >= other.tick_count.load(Relaxed) - 2
                {
                    continue;
                }
            }
            if (self as &dyn EntityBase).do_teams_allow_damage(target.as_ref()) {
                target.damage_with_context(
                    target.as_ref(),
                    if wing { 5.0 } else { 10.0 },
                    DamageType::MOB_ATTACK,
                    None,
                    Some(self),
                    Some(self),
                );
                EnchantmentHelper::on_post_attack(
                    self,
                    target.as_ref(),
                    &self.mob_entity.living_entity.held_item(self),
                    DamageType::MOB_ATTACK,
                );
            }
        }
    }

    fn tick_parts(&self) {
        let e = self.get_entity();
        let pos = e.pos.load();
        let yaw = e.yaw.load();
        let (p0, p5, p10, tails) = {
            let history = self
                .flight_history
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                history.get(0),
                history.get(5),
                history.get(10),
                [history.get(12), history.get(14), history.get(16)],
            )
        };
        let tilt = ((p5.y - p10.y) as f32 * 10.0).to_radians();
        let (ct, st) = (cos(tilt), sin(tilt));
        let angle = yaw.to_radians();
        let (s, c) = (sin(angle), cos(angle));
        let place = |i: usize, x: f32, y: f64, z: f32| {
            let part = &self.parts[i].entity;
            part.update_last_pos();
            part.set_pos(pos + Vector3::new(f64::from(x), y, f64::from(z)));
        };
        place(2, s * 0.5, 0.0, -c * 0.5);
        place(6, c * 4.5, 2.0, s * 4.5);
        place(7, -c * 4.5, 2.0, -s * 4.5);
        // The head and neck still use their previous positions during contact.
        if !self.mob_entity.living_entity.was_hurt_recently() {
            for wing in &self.parts[6..] {
                self.contact(
                    wing.entity
                        .bounding_box
                        .load()
                        .expand(4.0, 2.0, 4.0)
                        .shift(Vector3::new(0.0, -2.0, 0.0)),
                    true,
                );
            }
            for part in &self.parts[..2] {
                self.contact(part.entity.bounding_box.load().expand_all(1.0), false);
            }
        }
        let head_angle = angle
            - *self
                .yaw_rot_accel
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                * 0.01;
        let offset = if self.current_phase().is_sitting() {
            -1.0
        } else {
            (p5.y - p0.y) as f32
        };
        for (i, d) in [6.5, 5.5].into_iter().enumerate() {
            place(
                i,
                sin(head_angle) * d * ct,
                f64::from(offset + st * d),
                -cos(head_angle) * d * ct,
            );
        }
        for (i, p) in tails.into_iter().enumerate() {
            let rot = angle + wrap_degrees(p.y_rot - p5.y_rot).to_radians();
            let d = (i + 1) as f32 * 2.0;
            place(
                3 + i,
                -(s * 1.5 + sin(rot) * d) * ct,
                p.y - p5.y - f64::from((d + 1.5) * st) + 1.5,
                (c * 1.5 + cos(rot) * d) * ct,
            );
        }
        let mut wall = false;
        for part in &self.parts[..3] {
            wall |= self.check_walls(part.entity.bounding_box.load());
        }
        self.in_wall.store(wall, Relaxed);
    }

    fn ai_step(&self) {
        let e = self.get_entity();
        if self.mob_is_flapping() {
            e.emit_own_game_event(self, GameEvent::Flap);
        }
        self.o_flap_time.store(self.flap_time.load());
        if self.mob_entity.living_entity.health.load() <= 0.0 {
            return;
        }
        self.check_crystals();
        let v = e.velocity.load();
        let speed = 0.2 / (v.horizontal_length() as f32 * 10.0 + 1.0) * v.y.exp2() as f32;
        self.flap_time.store(
            self.flap_time.load()
                + if self.current_phase().is_sitting() {
                    0.1
                } else if self.in_wall.load(Relaxed) {
                    speed * 0.5
                } else {
                    speed
                },
        );
        e.yaw.store(wrap_degrees(e.yaw.load()));
        if self.mob_entity.is_no_ai() {
            self.flap_time.store(0.5);
            return;
        }
        self.flight_history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record(e.pos.load().y, e.yaw.load());
        let kind = self.current_phase();
        let mut phase = self.phase_manager.get_phase(kind);
        phase.tick(self);
        let next = self.current_phase();
        if next != kind {
            phase = self.phase_manager.get_phase(next);
            phase.tick(self);
        }
        if let Some(target) = phase.get_fly_target_location() {
            self.steer_toward(target, phase.get_fly_speed(), phase.get_turn_speed(self));
        }
        e.apply_effects_from_blocks(self);
        e.body_yaw.store(e.yaw.load());
        self.tick_parts();
        DragonFight::update_dragon(&self.mob_entity.living_entity, false);
    }

    pub fn hurt_part(
        &self,
        index: usize,
        mut amount: f32,
        damage_type: DamageType,
        position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        let phase = self.current_phase();
        if phase == EnderDragonPhase::Dying {
            return false;
        }
        if phase.is_perching()
            && damage_type.has_tag(&tag::DamageType::MINECRAFT_CANNOT_HURT_PERCHING_ENDER_DRAGON)
        {
            if let Some(direct) = source {
                direct.set_on_fire_for(1.0);
            }
            return false;
        }
        if index > 1 {
            amount = amount / 4.0 + amount.min(1.0);
        }
        if amount < 0.01 {
            return false;
        }
        if cause.and_then(EntityBase::get_player).is_some()
            || damage_type.has_tag(&tag::DamageType::MINECRAFT_ALWAYS_HURTS_ENDER_DRAGONS)
        {
            let living = &self.mob_entity.living_entity;
            let before = living.health.load();
            living.damage_with_context(self, amount, damage_type, position, source, cause);
            if self.current_phase().is_sitting() {
                let received = self.sitting_damage_received.load() + before - living.health.load();
                if received > 0.25 * living.get_max_health() {
                    self.sitting_damage_received.store(0.0);
                    self.set_phase(EnderDragonPhase::TakingOff);
                } else {
                    self.sitting_damage_received.store(received);
                }
            }
        }
        true
    }
}

impl Mob for EnderDragonEntity {
    fn mob_can_ride(&self, _vehicle: &dyn EntityBase) -> bool {
        false
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn is_monster_class(&self) -> bool {
        false
    }

    fn mob_can_use_portal(&self) -> bool {
        false
    }

    fn remove_when_far_away(&self, _distance_sq: f64) -> bool {
        false
    }

    fn has_global_tick_reach(&self) -> bool {
        // The podium search has no distance limit and the fight can change remote chunks.
        true
    }

    fn can_attack(&self, target: &dyn EntityBase) -> bool {
        target.can_be_seen_as_enemy()
    }

    fn mob_can_hit(&self) -> bool {
        false
    }

    fn collect_sub_entities(&self, parts: &mut Vec<Weak<dyn EntityBase>>) {
        for part in &self.parts {
            parts.push(Arc::downgrade(part) as Weak<dyn EntityBase>);
        }
    }

    fn mob_is_flapping(&self) -> bool {
        cos(self.o_flap_time.load() * std::f32::consts::TAU) <= -0.3
            && cos(self.flap_time.load() * std::f32::consts::TAU) >= -0.3
    }

    fn override_ai_step(&self) -> bool {
        self.ai_step();
        true
    }

    fn mob_hurt_server(
        &self,
        amount: f32,
        damage_type: DamageType,
        position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> Option<bool> {
        Some(self.hurt_part(2, amount, damage_type, position, source, cause))
    }

    fn mob_knockback(
        &self,
        _power: f64,
        _x: f64,
        _z: f64,
        _source: Option<&Entity>,
        _damage: f32,
        _comes_from_effect: bool,
    ) -> bool {
        self.current_phase().is_sitting()
    }

    fn on_die(&self, _source: Option<&dyn EntityBase>) {
        if !self.current_phase().is_sitting() {
            let living = &self.mob_entity.living_entity;
            living.set_health(1.0);
            living.dead.store(false, Relaxed);
            self.set_phase(EnderDragonPhase::Dying);
        }
    }

    fn mob_kill(&self, _caller: &dyn EntityBase) {
        self.get_entity().kill_and_emit_event(self);
        DragonFight::update_dragon(&self.mob_entity.living_entity, true);
    }

    fn emits_entity_die_game_event(&self) -> bool {
        true
    }

    fn should_drop_experience(&self) -> bool {
        false
    }

    fn uses_default_death_timer(&self) -> bool {
        false
    }

    fn base_tick(&self) {
        if self.mob_entity.living_entity.health.load() > 0.0 {
            return;
        }
        // Entities can tick before the arena has reconciled a saved death.
        let e = self.get_entity();
        let world = e.world.load();
        if let Some(fight) = &world.dragon_fight
            && !DragonFight::can_tick_death(fight, self)
        {
            return;
        }
        let xp = if DragonFight::update_dragon(&self.mob_entity.living_entity, false) {
            12000
        } else {
            500
        };
        let time = self.dragon_death_time.load(Relaxed).saturating_add(1);
        self.dragon_death_time.store(time, Relaxed);
        let drops = world.level_info.load().game_rules.mob_drops;
        if time > 150 && time % 5 == 0 && drops {
            ExperienceOrbEntity::spawn(&world, e.pos.load(), xp * 8 / 100);
        }
        if time == 1 && !e.is_silent() {
            world.sync_global_world_event(WorldEvent::SoundDragonDeath, e.block_pos.load(), 0);
        }
        let rise = Vector3::new(0.0, f64::from(0.1f32), 0.0);
        self.move_entity(self, rise);
        for part in &self.parts {
            part.entity.update_last_pos();
            part.entity.set_pos(part.entity.pos.load() + rise);
        }
        if time >= 200 {
            if drops {
                ExperienceOrbEntity::spawn(&world, e.pos.load(), xp / 5);
            }
            DragonFight::update_dragon(&self.mob_entity.living_entity, true);
            self.get_entity().kill_and_emit_event(self);
        }
    }

    fn mob_init_data_tracker(&self) {
        self.get_entity().set_synced_data(
            tracked_data::ender_dragon::DATA_PHASE,
            VarInt(self.current_phase().network_id()),
        );
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        if let Some(uuid) = self.summoning_crystal.load() {
            nbt.put_uuid("PumpkinSummoningCrystal", uuid);
        }
        nbt.put_int("DragonPhase", self.current_phase().network_id());
        nbt.put_int("DragonDeathTime", self.dragon_death_time.load(Relaxed));
        nbt.put_float(
            "sitting_damage_received",
            self.sitting_damage_received.load(),
        );
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        // Chunk loading constructs the parts before restoring the parent's position.
        if self.mob_entity.is_no_ai() {
            let pos = self.get_entity().pos.load();
            for part in &self.parts {
                part.entity.set_pos(pos);
                part.entity.update_last_pos();
            }
        }
        self.summoning_crystal
            .store(nbt.get_uuid("PumpkinSummoningCrystal"));
        if let Some(id) = nbt.get_numeric_int("DragonPhase") {
            self.set_phase(EnderDragonPhase::from_id(id));
        }
        self.dragon_death_time
            .store(nbt.get_numeric_int("DragonDeathTime").unwrap_or(0), Relaxed);
        self.sitting_damage_received.store(
            nbt.get_numeric_float("sitting_damage_received")
                .unwrap_or(0.0),
        );
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        Some(Sound::EntityEnderDragonAmbient)
    }

    fn as_custom_sound(&self) -> Option<&dyn CustomSound> {
        Some(self)
    }
}
impl CustomSound for EnderDragonEntity {
    fn sound_volume(&self) -> f32 {
        5.0
    }

    fn hurt_sound(&self) -> Option<Sound> {
        Some(Sound::EntityEnderDragonHurt)
    }

    fn death_sound(&self) -> Option<Sound> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;
    use pumpkin_data::dimension::Dimension;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lethal_hits_only_start_the_final_flight_in_the_air()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        for phase in [EnderDragonPhase::Circling, EnderDragonPhase::SitScanning] {
            let dragon = EnderDragonEntity::new(Entity::new(
                world.clone(),
                Vector3::new(0.0, 100.0, 0.0),
                &EntityType::ENDER_DRAGON,
            ));
            assert!(world.add_entity_silent(dragon.clone()));
            dragon.set_phase(phase);
            let living = &dragon.mob_entity.living_entity;
            living.set_health(8.0);
            let neck = dragon.parts[1].as_ref();
            assert!(neck.damage_with_context(neck, 8.0, DamageType::EXPLOSION, None, None, None));
            if phase == EnderDragonPhase::Circling {
                assert_eq!(dragon.current_phase(), EnderDragonPhase::Dying);
                assert_eq!(living.health.load(), 1.0);
                assert!(living.is_alive());
                living.entity.set_pos(Vector3::new(0., 500., 0.));
                dragon.tick(dragon.as_ref(), &server);
                assert_eq!(living.health.load(), 0.);
                assert_eq!(dragon.dragon_death_time.load(Relaxed), 0);
                dragon.tick(dragon.as_ref(), &server);
                assert_eq!(dragon.dragon_death_time.load(Relaxed), 1);
                assert_eq!(living.death_time.load(Relaxed), 0);
            } else {
                assert_eq!(living.health.load(), 0.0);
                for _ in 0..199 {
                    dragon.tick(dragon.as_ref(), &server);
                }
                assert!(!living.entity.is_removed());
                dragon.tick(dragon.as_ref(), &server);
                assert!(living.entity.is_removed());
                assert!((living.entity.pos.load().y - 120.0).abs() < 1e-5);
            }
        }
        server.shutdown().await;
        Ok(())
    }
}
