use crate::entity::ai::pathfinder::node::PathType;
use std::sync::{
    Arc, Mutex, MutexGuard,
    atomic::{AtomicI32, Ordering},
};

mod ai;
mod anger;
mod listener;
mod sonic_boom;
#[cfg(test)]
mod tests;

use crate::entity::{
    ai::brain::{
        Brain, BrainState,
        memory::{BlockPosTracker, PackedMemories, PositionTracker, types},
    },
    custom_sound::CustomSound,
    mob::spawn::{EntitySpawnReason, SpawnGroupData},
};
use crate::plugin::api::events::entity::{WardenAngerChangeEvent, entity_target::TargetReason};
use anger::{AGITATED, ANGRY, AngerManagement};
use pumpkin_data::{
    BlockState,
    damage::DamageType,
    tag::{self, Taggable},
    tracked_data,
};
use pumpkin_data::{
    effect::StatusEffect,
    entity::{EntityPose, EntityType},
    potion::Effect,
    sound::Sound,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::bedrock::client::set_actor_data::{
    MetadataValue, SyncedActorDataList, entity_data_flag as flag, entity_data_key as key,
};
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::effect::add_effect_to_players_around;
use crate::entity::mob::spawn::SpawnRuleLevel;
use crate::entity::{
    Entity, EntityBase,
    mob::{Mob, MobEntity},
};
use crate::world::{World, entity_tracker::PendingActorData};

const EMERGE_DURATION: i32 = 134;
const EMERGE_EXIT_RETRY_TICKS: i32 = 10;
const DARKNESS_DISPLAY_LIMIT: i32 = 200;
const DARKNESS_DURATION: i32 = 260;
const DARKNESS_RADIUS: f64 = 20.0;
const DARKNESS_INTERVAL: i32 = 120;

pub(in crate::entity) fn set_bedrock_pose(
    entity: &Entity,
    pose: EntityPose,
    data: &mut SyncedActorDataList,
) {
    const fn mask(flag: u32) -> i64 {
        1 << (flag - 64)
    }
    const POSES: i64 =
        mask(flag::EMERGING) | mask(flag::DIGGING) | mask(flag::SNIFFING) | mask(flag::ROARING);
    let value = match pose {
        EntityPose::Emerging => mask(flag::EMERGING),
        EntityPose::Digging => mask(flag::DIGGING),
        EntityPose::Sniffing => mask(flag::SNIFFING),
        EntityPose::Roaring => mask(flag::ROARING),
        _ => 0,
    };
    let previous = entity
        .bedrock_flags_two
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |flags| {
            Some((flags & !POSES) | value)
        })
        .unwrap_or_else(|old| old);
    data.set(
        key::FLAGS_TWO,
        MetadataValue::Int64((previous & !POSES) | value),
    );
}

fn in_particle_range(player: &crate::entity::player::Player, pos: Vector3<f64>) -> bool {
    use crate::world::vibration::PARTICLE_SEND_DISTANCE;
    player
        .get_entity()
        .block_pos
        .load()
        .to_centered_f64()
        .squared_distance_to_vec(&pos)
        < PARTICLE_SEND_DISTANCE * PARTICLE_SEND_DISTANCE
}

// The Bedrock animation controllers already play the emerge, dig, sniff,
// roar and clicking sounds. Only send the remaining actor events here.
fn bedrock_sound(entity: &Entity, sound: &str) {
    if !entity.is_silent() {
        entity
            .world
            .load()
            .play_bedrock_actor_sound(sound, &entity.pos.load(), "minecraft:warden");
    }
}

enum PoseExit {
    // Only poses entered by a behavior belong to the Brain that started it.
    Behavior(EntityPose, Arc<()>),
    Retry(EntityPose),
    // Keep the short hitbox after a plugin veto without firing an event every tick.
    VetoedEmergence(i32),
    AwaitEmergence,
}

pub struct WardenEntity {
    pose_exit: crossbeam::atomic::AtomicCell<Option<PoseExit>>,
    eye_offset: f32,
    listener: Mutex<listener::Listener>,
    heartbeat_interval: AtomicI32,
    pub(in crate::entity) pending_metadata: PendingActorData,
    pub mob_entity: MobEntity,
    anger: Mutex<AngerManagement>,
}

struct WardenBehavior;

impl crate::entity::EntityBehavior for WardenBehavior {
    fn can_ride(&self) -> bool {
        false
    }
}

impl WardenEntity {
    pub fn new(mut entity: Entity) -> Arc<Self> {
        entity.behavior = Some(Arc::new(WardenBehavior));
        let eye_offset = entity.get_eye_height() as f32;
        let mut mob_entity = MobEntity::new(entity);
        let mut navigation = mob_entity
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        navigation.set_can_float(true);
        navigation.set_pathfinding_malus(PathType::UnpassableRail, 0.0);
        navigation.set_pathfinding_malus(PathType::DamageOther, 8.0);
        navigation.set_pathfinding_malus(PathType::PowderSnow, 8.0);
        navigation.set_pathfinding_malus(PathType::Lava, 8.0);
        navigation.set_pathfinding_malus(PathType::DamageFire, 0.0);
        navigation.set_pathfinding_malus(PathType::DangerFire, 0.0);
        drop(navigation);
        mob_entity.brain_attack_target_filter =
            Some(|kind| kind != &EntityType::WARDEN && kind != &EntityType::ARMOR_STAND);
        Arc::new(Self {
            mob_entity,
            pose_exit: crossbeam::atomic::AtomicCell::new(None),
            eye_offset,
            listener: Mutex::default(),
            anger: Mutex::default(),
            heartbeat_interval: AtomicI32::new(40),
            pending_metadata: PendingActorData::default(),
        })
    }

    fn anger(&self) -> MutexGuard<'_, AngerManagement> {
        self.anger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn underground(&self) -> bool {
        matches!(
            self.get_entity().pose.load(),
            EntityPose::Emerging | EntityPose::Digging
        )
    }

    fn can_target_entity(&self, target: &dyn EntityBase) -> bool {
        let entity = target.get_entity();
        let world = self.get_entity().world.load();
        target
            .get_living_entity()
            .is_some_and(|living| !living.is_dead_or_dying())
            && Arc::ptr_eq(&world, &entity.world.load())
            && !target
                .get_player()
                .is_some_and(|p| p.is_creative() || p.is_spectator())
            && !target.is_allied_to(self)
            && entity.entity_type != &EntityType::ARMOR_STAND
            && entity.entity_type != &EntityType::WARDEN
            && !entity.invulnerable.load(Ordering::Relaxed)
            && world
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_within_bounds_aabb(&entity.bounding_box.load())
    }

    fn active_anger(&self) -> i32 {
        let target = self.mob_entity.stored_target();
        self.anger().active_anger(target.as_deref())
    }

    fn sync_anger(&self) {
        let entity = self.get_entity();
        let anger = self.active_anger();
        if !entity.set_synced_data(tracked_data::warden::CLIENT_ANGER_LEVEL, VarInt(anger)) {
            return;
        }
        let interval = 40 - ((anger as f32 / ANGRY as f32).clamp(0.0, 1.0) * 30.0).floor() as i32;
        self.heartbeat_interval.store(interval, Ordering::Relaxed);
        entity.init_bedrock_flags();
        let mask = 1 << flag::ANGRY;
        let flags = if anger >= ANGRY {
            entity.bedrock_flags.fetch_or(mask, Ordering::Relaxed) | mask
        } else {
            entity.bedrock_flags.fetch_and(!mask, Ordering::Relaxed) & !mask
        };
        let mut data = SyncedActorDataList::new();
        data.set(key::HEARTBEAT_INTERVAL_TICKS, MetadataValue::Int(interval));
        data.set(key::FLAGS, MetadataValue::Int64(flags));
        entity.send_bedrock_actor_data(&data);
    }

    fn refresh_dig_cooldown(brain: &mut BrainState) {
        if brain.has_memory_value(types::DIG_COOLDOWN.id()) {
            brain.set_with_expiry(types::DIG_COOLDOWN, (), ai::DIGGING_COOLDOWN);
        }
    }

    fn increase_anger(&self, target: &Arc<dyn EntityBase>, amount: i32, listen: bool) {
        if self.mob_entity.is_no_ai() || !self.can_target_entity(target.as_ref()) {
            return;
        }
        let entity = self.get_entity();
        let world = entity.world.load_full();
        let (owner, revision) = self.mob_entity.with_brain(self, |brain| {
            Self::refresh_dig_cooldown(brain);
            (brain.identity(), brain.attack_target_revision())
        });
        let (old, proposed) = self.anger().proposed(target.as_ref(), amount);
        // VibrationInfo may already retain a detached source. Only a removal
        // during the synchronous anger event invalidates this proposal.
        let was_removed = target.get_entity().is_removed();
        let next = if let Some(server) = world.server.upgrade() {
            let event = server.plugin_manager.fire_blocking(
                &server,
                WardenAngerChangeEvent {
                    entity_id: entity.entity_id,
                    target_id: target.get_entity().entity_id,
                    old_anger: old,
                    new_anger: proposed,
                    cancelled: false,
                },
            );
            if event.cancelled
                || event.new_anger < 0
                || (!was_removed && target.get_entity().is_removed())
            {
                return;
            }
            event.new_anger
        } else {
            proposed
        };
        if entity.is_removed()
            || !Arc::ptr_eq(&world, &entity.world.load())
            || self.mob_entity.is_no_ai()
            || !self.can_target_entity(target.as_ref())
        {
            return;
        }
        let applied = self.mob_entity.with_brain(self, |brain| {
            if !brain.has_identity(&owner) {
                return false;
            }
            let mut anger = self.anger();
            if anger.proposed(target.as_ref(), amount) != (old, proposed) {
                return false;
            }
            anger.set(target.clone(), next);
            if target.get_player().is_some()
                && next >= ANGRY
                && brain.attack_target_revision() == revision
                && brain
                    .get(types::ATTACK_TARGET)
                    .is_none_or(|t| t.get_player().is_none())
            {
                brain.erase(types::ATTACK_TARGET.id());
            }
            true
        });
        if applied && listen && entity.pose.load() != EntityPose::Roaring {
            let sound = if self.active_anger() >= AGITATED {
                Sound::EntityWardenListeningAngry
            } else {
                Sound::EntityWardenListening
            };
            self.play_entity_sound(sound, 10.0, self.mob_entity.living_entity.get_pitch());
            bedrock_sound(
                entity,
                if sound == Sound::EntityWardenListeningAngry {
                    "listening_angry"
                } else {
                    "listening"
                },
            );
        }
    }

    // A plugin can accept the event but clear the proposed target. Only
    // acquiring a target starts the delay before the first sonic boom.
    fn set_attack_target(&self, target: Arc<dyn EntityBase>) -> bool {
        if !self.set_mob_target(Some(target), TargetReason::Angry) {
            return false;
        }
        self.mob_entity.with_brain(self, |brain| {
            if brain.has_memory_value(types::ATTACK_TARGET.id()) {
                brain.erase(types::ROAR_TARGET.id());
                brain.erase(types::CANT_REACH_WALK_TARGET_SINCE.id());
                brain.set_with_expiry(types::SONIC_BOOM_COOLDOWN, (), 200);
            }
        });
        true
    }

    fn disturb(&self, pos: BlockPos) {
        let world = self.get_entity().world.load();
        if !world
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_block(pos.0.x, pos.0.z)
        {
            return;
        }
        self.mob_entity.with_brain(self, |brain| {
            if brain.has_memory_value(types::ATTACK_TARGET.id()) || self.angry_at(brain).is_some() {
                return;
            }
            Self::refresh_dig_cooldown(brain);
            brain.set_with_expiry(types::SNIFF_COOLDOWN, (), 100);
            brain.set_with_expiry(
                types::LOOK_TARGET,
                Arc::new(BlockPosTracker::new(pos)) as Arc<dyn PositionTracker>,
                100,
            );
            brain.set_with_expiry(types::DISTURBANCE_LOCATION, pos, 100);
            brain.erase(types::WALK_TARGET.id());
        });
    }

    fn angry_at(&self, state: &BrainState) -> Option<Arc<dyn EntityBase>> {
        let anger = self.anger();
        if anger.active_anger(state.get(types::ATTACK_TARGET).map(AsRef::as_ref)) >= ANGRY {
            anger.active_entity(self)
        } else {
            None
        }
    }

    fn still_current(&self, world: &Arc<World>, owner: &Arc<()>) -> bool {
        let entity = self.get_entity();
        !entity.is_removed()
            && Arc::ptr_eq(world, &entity.world.load())
            && self
                .mob_entity
                .with_brain(self, |brain| brain.has_identity(owner))
    }

    // A plugin can replace the Brain or change targets (including A -> B -> A)
    // from a packet or damage callback. Only continue the captured attack.
    fn attack_guard<'a>(&'a self, target: &'a dyn EntityBase) -> impl Fn() -> bool + 'a {
        let world = self.get_entity().world.load_full();
        let (owner, revision) = self.mob_entity.with_brain(self, |brain| {
            (brain.identity(), brain.attack_target_revision())
        });
        move || {
            let victim = target.get_entity();
            !victim.is_removed()
                && Arc::ptr_eq(&world, &victim.world.load())
                && self.still_current(&world, &owner)
                && self.mob_entity.with_brain(self, |brain| {
                    brain.attack_target_revision() == revision
                        && brain
                            .get(types::ATTACK_TARGET)
                            .is_none_or(|current| std::ptr::eq(current.get_entity(), victim))
                })
        }
    }

    fn change_pose(&self, pose: EntityPose) -> bool {
        let entity = self.get_entity();
        let world = entity.world.load_full();
        let owner = self.mob_entity.with_brain(self, Brain::identity);
        let previous = entity.pose.load();
        entity.set_pose_if(pose, || {
            entity.pose.load() == previous && self.still_current(&world, &owner)
        });
        let current = self.still_current(&world, &owner);
        if entity.pose.load() == pose {
            // Metadata observers can replace the Brain after the pose commits.
            // Keep the initiating identity so the next tick can detect that exit.
            if matches!(
                pose,
                EntityPose::Digging | EntityPose::Sniffing | EntityPose::Roaring
            ) {
                self.pose_exit.store(Some(PoseExit::Behavior(pose, owner)));
            } else if current {
                self.pose_exit.take();
            }
            return current;
        }
        if pose == EntityPose::Standing
            && previous != pose
            && entity.pose.load() == previous
            && !entity.is_removed()
            && Arc::ptr_eq(&world, &entity.world.load())
        {
            let pending = match previous {
                EntityPose::Emerging if !current => PoseExit::AwaitEmergence,
                EntityPose::Emerging => PoseExit::VetoedEmergence(EMERGE_EXIT_RETRY_TICKS),
                _ => PoseExit::Retry(previous),
            };
            self.pose_exit.store(Some(pending));
        }
        false
    }

    fn retry_interrupted_exit(&self, owner: &Arc<()>) {
        let Some(pending) = self.pose_exit.take() else {
            return;
        };
        let pose = self.get_entity().pose.load();
        match pending {
            PoseExit::Behavior(previous, ref started_by) => {
                if pose != previous {
                    return;
                }
                // A restored sniff resumes from memory without setting its pose again.
                if Arc::ptr_eq(started_by, owner)
                    || (pose == EntityPose::Sniffing
                        && self.mob_entity.with_brain(self, |brain| {
                            brain.has_memory_value(types::IS_SNIFFING.id())
                        }))
                {
                    self.pose_exit.store(Some(pending));
                    return;
                }
            }
            PoseExit::Retry(previous) if pose != previous => return,
            PoseExit::VetoedEmergence(remaining) => {
                if pose != EntityPose::Emerging {
                    return;
                }
                if remaining > 1 {
                    self.pose_exit
                        .store(Some(PoseExit::VetoedEmergence(remaining - 1)));
                    return;
                }
            }
            PoseExit::AwaitEmergence => {
                if pose != EntityPose::Emerging {
                    return;
                }
                // Restored memories tick before behaviors can start. Wait for
                // either a real restart or expiry, including TTL zero and one.
                if self.mob_entity.with_brain(self, |brain| {
                    brain.has_memory_value(types::IS_EMERGING.id())
                }) {
                    self.pose_exit.store(Some(pending));
                    return;
                }
            }
            PoseExit::Retry(_) => {}
        }
        self.change_pose(EntityPose::Standing);
    }

    pub fn emerge(&self) {
        let entity = &self.mob_entity.living_entity.entity;
        self.mob_entity.with_brain(self, |brain| {
            brain.set_with_expiry(types::DIG_COOLDOWN, (), ai::DIGGING_COOLDOWN);
        });
        if !self.change_pose(EntityPose::Emerging) {
            return;
        }
        self.mob_entity.with_brain(self, |brain| {
            brain.set_with_expiry(types::IS_EMERGING, (), i64::from(EMERGE_DURATION));
        });
        self.play_entity_sound(Sound::EntityWardenAgitated, 5.0, 1.0);
        bedrock_sound(entity, "agitated");
    }

    pub fn apply_darkness_around(
        world: &World,
        position: Vector3<f64>,
        source: Option<&dyn EntityBase>,
        radius: f64,
    ) {
        let darkness = Effect {
            effect_type: &StatusEffect::DARKNESS,
            duration: DARKNESS_DURATION,
            amplifier: 0,
            ambient: false,
            show_particles: false,
            show_icon: false,
            blend: false,
        };
        add_effect_to_players_around(
            world,
            source,
            position,
            radius,
            &darkness,
            DARKNESS_DISPLAY_LIMIT,
        );
    }
}

impl CustomSound for WardenEntity {
    fn death_sound(&self) -> Option<Sound> {
        Some(Sound::EntityWardenDeath)
    }
    fn hurt_sound(&self) -> Option<Sound> {
        Some(Sound::EntityWardenHurt)
    }
    fn sound_volume(&self) -> f32 {
        4.0
    }
}

impl Mob for WardenEntity {
    fn as_custom_sound(&self) -> Option<&dyn CustomSound> {
        Some(self)
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        if self.underground() || self.get_entity().pose.load() == EntityPose::Roaring {
            return None;
        }
        Some(match self.active_anger() {
            ANGRY.. => Sound::EntityWardenAngry,
            AGITATED.. => Sound::EntityWardenAgitated,
            _ => Sound::EntityWardenAmbient,
        })
    }

    fn play_ambient_sound(&self) {
        if let Some(sound) = self.get_ambient_sound() {
            self.make_sound(sound);
            bedrock_sound(
                self.get_entity(),
                match sound {
                    Sound::EntityWardenAgitated => "agitated",
                    Sound::EntityWardenAngry => "angry",
                    _ => "ambient",
                },
            );
        }
    }

    fn remove_when_far_away(&self, _: f64) -> bool {
        false
    }

    fn has_global_tick_reach(&self) -> bool {
        // Suspects can leave follow range before their next anger tick.
        true
    }

    fn can_attack(&self, target: &dyn EntityBase) -> bool {
        self.can_target_entity(target)
    }

    fn mob_bedrock_spawn_metadata(&self) -> Option<SyncedActorDataList> {
        let mut data = SyncedActorDataList::new();
        data.set(
            key::HEARTBEAT_INTERVAL_TICKS,
            MetadataValue::Int(self.heartbeat_interval.load(Ordering::Relaxed)),
        );
        Some(data)
    }

    fn for_each_game_event_listener(
        &self,
        visit: &mut dyn FnMut(&dyn crate::world::game_event::GameEventListener),
    ) {
        visit(self);
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.save_listener(nbt);
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.restore_listener(nbt);
        *self.anger() = AngerManagement::read(nbt);
        if nbt.get_compound("Brain").is_some() {
            // Replacing a live Brain drops the running behavior without
            // calling its stop hook. A restored emergence can reclaim the pose.
            if self.get_entity().pose.load() == EntityPose::Emerging {
                self.pose_exit.store(Some(PoseExit::AwaitEmergence));
            }
            // Older Pumpkin saves wrote the generic Mob Brain but neither
            // Warden compound. Those persistent mobs never ran finalize_spawn.
            if self.mob_entity.persistence_required.load(Ordering::Relaxed)
                && nbt.get("anger").is_none()
                && nbt.get("listener").is_none()
            {
                self.mob_entity.with_brain(self, |brain| {
                    if !brain.has_memory_value(types::DIG_COOLDOWN.id()) {
                        brain.set_with_expiry(types::DIG_COOLDOWN, (), ai::DIGGING_COOLDOWN);
                    }
                });
            }
            self.get_entity().set_bedrock_flag(flag::SONIC_BOOM, false);
        }
        self.sync_anger();
    }

    fn do_hurt_target(&self, target: &dyn EntityBase) -> bool {
        let entity = self.get_entity();
        let current = self.attack_guard(target);
        entity.world.load().send_entity_status(
            entity,
            pumpkin_data::entity::EntityStatus::StartAttacking,
            pumpkin_protocol::bedrock::server::ActorEventID::StartAttacking,
        );
        if !current() {
            return false;
        }
        bedrock_sound(entity, "attack");
        if !current() {
            return false;
        }
        self.play_entity_sound(
            Sound::EntityWardenAttackImpact,
            10.0,
            self.mob_entity.living_entity.get_pitch(),
        );
        if !current() || !self.can_target_entity(target) {
            return false;
        }
        self.mob_entity
            .with_brain(self, |brain| sonic_boom::set_cooldown(brain));
        self.mob_entity.try_attack(self, target)
    }

    fn mob_next_step(&self) -> f32 {
        self.get_entity().move_dist.load() + 0.55
    }

    fn mob_is_invulnerable_to(
        &self,
        damage: &DamageType,
        _: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        (self.underground()
            && !damage.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_INVULNERABILITY))
            || self.get_entity().is_invulnerable_to(damage, cause)
    }

    fn post_damage_with_context(
        &self,
        _: DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) {
        if self.mob_entity.is_no_ai() || self.underground() {
            return;
        }
        let Some(attacker) = cause else {
            return;
        };
        let entity = self.get_entity();
        let Some(target) = entity
            .world
            .load()
            .get_entity_by_id(attacker.get_entity().entity_id)
        else {
            return;
        };
        let world = entity.world.load_full();
        let owner = self.mob_entity.with_brain(self, Brain::identity);
        self.increase_anger(&target, ANGRY + 20, false);
        if !self.still_current(&world, &owner)
            || target.get_entity().is_removed()
            || !Arc::ptr_eq(&world, &target.get_entity().world.load())
        {
            return;
        }
        if self.mob_entity.stored_target().is_none()
            && target.get_living_entity().is_some()
            && (source.is_some_and(|s| s.get_entity().entity_id == target.get_entity().entity_id)
                || (entity.pos.load() - target.get_entity().pos.load()).length_squared() < 25.0)
        {
            self.set_attack_target(target);
        }
    }

    fn do_push(&self, other: &Arc<dyn EntityBase>) {
        if !self.mob_entity.is_no_ai()
            && self.mob_entity.with_brain(self, |brain| {
                if brain.has_memory_value(types::TOUCH_COOLDOWN.id()) {
                    return false;
                }
                brain.set_with_expiry(types::TOUCH_COOLDOWN, (), 20);
                true
            })
        {
            let world = self.get_entity().world.load_full();
            let owner = self.mob_entity.with_brain(self, Brain::identity);
            self.increase_anger(other, 35, true);
            if !self.still_current(&world, &owner) {
                return;
            }
            self.disturb(other.get_entity().block_pos.load());
        }
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        reason: EntitySpawnReason,
        group: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        if matches!(reason, EntitySpawnReason::Triggered) {
            self.emerge();
        } else {
            self.mob_entity.with_brain(self, |brain| {
                brain.set_with_expiry(types::DIG_COOLDOWN, (), ai::DIGGING_COOLDOWN);
            });
        }
        self.default_finalize_spawn(world, group)
    }

    fn make_brain(&self, packed: &PackedMemories) -> Brain {
        ai::make_brain(self, packed)
    }

    fn prepare_mob_tick(&self) -> bool {
        let world = self.get_entity().world.load_full();
        let owner = self.mob_entity.with_brain(self, Brain::identity);
        self.pending_metadata
            .retry(&world, self.get_entity().entity_id);
        if !self.still_current(&world, &owner) {
            return false;
        }
        self.retry_interrupted_exit(&owner);
        if !self.still_current(&world, &owner) {
            return false;
        }
        self.tick_listener();
        if !self.still_current(&world, &owner) {
            return false;
        }
        if self.mob_entity.persistence_required.load(Ordering::Relaxed)
            || self.requires_custom_persistence()
        {
            self.mob_entity
                .with_brain(self, |brain| Self::refresh_dig_cooldown(brain));
        }
        true
    }

    fn get_walk_target_value_in(
        &self,
        _pos: &pumpkin_util::math::position::BlockPos,
        _level: &dyn SpawnRuleLevel,
    ) -> f32 {
        0.0
    }

    fn mob_ignore_explosion(&self, _: &crate::world::Explosion<'_>, _: &World) -> bool {
        self.underground()
    }

    fn mob_dampens_vibrations(&self) -> bool {
        true
    }

    fn mob_is_pushable(&self) -> bool {
        let pose = self.mob_entity.living_entity.entity.pose.load();
        pose != EntityPose::Digging
            && pose != EntityPose::Emerging
            && self.mob_entity.living_entity.is_pushable()
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityWardenStep, 10.0, 1.0);
        bedrock_sound(self.get_entity(), "step");
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        let entity = &self.mob_entity.living_entity.entity;
        let world = entity.world.load_full();
        let owner = self.mob_entity.with_brain(self, Brain::identity);
        self.mob_entity.tick_brain(self);
        if !self.still_current(&world, &owner) {
            return;
        }
        if (entity.tick_count.load(Ordering::Relaxed) + entity.entity_id) % DARKNESS_INTERVAL == 0 {
            Self::apply_darkness_around(
                &entity.world.load(),
                entity.pos.load(),
                Some(self),
                DARKNESS_RADIUS,
            );
            if !self.still_current(&world, &owner) {
                return;
            }
        }
        if entity.tick_count.load(Ordering::Relaxed) % 20 == 0 {
            self.anger().tick(self);
            self.sync_anger();
            if !self.still_current(&world, &owner) {
                return;
            }
        }
        self.mob_entity
            .with_brain(self, |brain| ai::update_activity(brain));
    }

    fn check_spawn_obstruction(&self, level: &dyn SpawnRuleLevel) -> bool {
        let entity = &self.mob_entity.living_entity.entity;
        let bounding_box = entity.bounding_box.load();
        let pos = entity.pos.load();
        let full = pumpkin_util::math::boundingbox::BoundingBox::new_from_pos(
            pos.x,
            pos.y,
            pos.z,
            &Entity::type_dimensions(entity.entity_type),
        );
        !level.contains_any_liquid(bounding_box)
            && level.world().is_unobstructed(entity)
            && level.is_space_empty(full)
            && level.world().no_entity_collision(Some(self), full)
            && level.world().no_border_collision(self, full)
    }
}
