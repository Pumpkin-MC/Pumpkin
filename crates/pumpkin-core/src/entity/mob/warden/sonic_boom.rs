use pumpkin_data::{
    attributes::Attributes,
    damage::DamageType,
    entity::{EntityStatus, EntityType},
    particle::Particle,
    sound::Sound,
};
use pumpkin_protocol::bedrock::client::level_event::CSonicExplosion;
use pumpkin_protocol::bedrock::{client::set_actor_data::entity_data_flag, server::ActorEventID};
use pumpkin_util::math::vector3::Vector3;

use crate::entity::{
    EntityBase,
    ai::brain::{
        BrainState, BrainTick,
        behavior::Behavior,
        memory::{MemoryModuleId, MemoryStatus, types},
    },
    attachment_point,
    mob::Mob,
};

const DISTANCE_XZ: f64 = 15.0;
const DISTANCE_Y: f64 = 20.0;
const KNOCKBACK_VERTICAL: f64 = 0.5;
const KNOCKBACK_HORIZONTAL: f64 = 2.5;
const COOLDOWN: i64 = 40;
const TICKS_BEFORE_PLAYING_SOUND: i64 = 34;
const DURATION: i32 = 60;

pub(super) fn set_cooldown(brain: &mut BrainState) {
    brain.set_with_expiry(types::SONIC_BOOM_COOLDOWN, (), COOLDOWN);
}

fn in_range(mob: &dyn Mob, target: &dyn EntityBase) -> bool {
    let delta = target.get_entity().pos.load() - mob.get_entity().pos.load();
    delta.horizontal_length_squared() < DISTANCE_XZ * DISTANCE_XZ && delta.y.abs() < DISTANCE_Y
}

pub(super) struct SonicBoom;

impl Behavior for SonicBoom {
    fn debug_name(&self) -> &'static str {
        "SonicBoom"
    }
    fn min_duration(&self) -> i32 {
        DURATION
    }
    fn max_duration(&self) -> i32 {
        DURATION
    }
    fn entry_conditions(&self) -> &[(MemoryModuleId, MemoryStatus)] {
        const CONDITIONS: &[(MemoryModuleId, MemoryStatus)] = &[
            (types::ATTACK_TARGET.id(), MemoryStatus::ValuePresent),
            (types::SONIC_BOOM_COOLDOWN.id(), MemoryStatus::ValueAbsent),
            (types::SONIC_BOOM_SOUND_DELAY.id(), MemoryStatus::Registered),
            (
                types::SONIC_BOOM_SOUND_COOLDOWN.id(),
                MemoryStatus::Registered,
            ),
        ];
        CONDITIONS
    }
    fn check_extra_start_conditions(&mut self, tick: &mut BrainTick<'_>) -> bool {
        tick.state
            .get(types::ATTACK_TARGET)
            .is_some_and(|target| in_range(tick.mob, target.as_ref()))
    }
    fn can_still_use(&mut self, _: &mut BrainTick<'_>) -> bool {
        true
    }
    fn start(&mut self, tick: &mut BrainTick<'_>) {
        tick.state
            .set_with_expiry(types::ATTACK_COOLING_DOWN, true, i64::from(DURATION));
        tick.state.set_with_expiry(
            types::SONIC_BOOM_SOUND_DELAY,
            (),
            TICKS_BEFORE_PLAYING_SOUND,
        );
        tick.defer(|mob| {
            mob.get_entity()
                .set_bedrock_flag(entity_data_flag::SONIC_BOOM, true);
        });
        tick.defer(|mob| {
            let entity = mob.get_entity();
            entity.world.load().send_entity_status(
                entity,
                EntityStatus::SonicCharge,
                ActorEventID::None,
            );
        });
        tick.defer(|mob| super::bedrock_sound(mob.get_entity(), "sonic_charge"));
        tick.defer(|mob| mob.play_entity_sound(Sound::EntityWardenSonicCharge, 3.0, 1.0));
    }
    fn tick(&mut self, tick: &mut BrainTick<'_>) {
        if let Some(target) = tick.state.get(types::ATTACK_TARGET) {
            tick.mob
                .get_mob_entity()
                .look_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .look_at_position(tick.mob, target.get_entity().pos.load());
        }
        if tick
            .state
            .has_memory_value(types::SONIC_BOOM_SOUND_DELAY.id())
            || tick
                .state
                .has_memory_value(types::SONIC_BOOM_SOUND_COOLDOWN.id())
        {
            return;
        }
        tick.state.set_with_expiry(
            types::SONIC_BOOM_SOUND_COOLDOWN,
            (),
            i64::from(DURATION) - TICKS_BEFORE_PLAYING_SOUND,
        );
        if let Some(target) = tick.state.get(types::ATTACK_TARGET).cloned() {
            tick.defer(move |mob| fire(mob, target.as_ref()));
        }
    }
    fn stop(&mut self, tick: &mut BrainTick<'_>, _: bool) {
        set_cooldown(tick.state);
        tick.defer(|mob| {
            mob.get_entity()
                .set_bedrock_flag(entity_data_flag::SONIC_BOOM, false);
        });
    }
}

fn fire(mob: &dyn Mob, target: &dyn EntityBase) {
    if !mob.can_attack(target) || !in_range(mob, target) {
        return;
    }
    let Some(warden) = mob.cast_any().downcast_ref::<super::WardenEntity>() else {
        return;
    };
    let current = warden.attack_guard(target);
    let entity = mob.get_entity();
    let world = entity.world.load_full();
    let origin = entity.pos.load()
        + attachment_point(
            EntityType::WARDEN_CHEST_ATTACHMENT,
            f64::from(entity.scale.load()),
            entity.yaw.load(),
        );
    let delta = target.get_eye_pos() - origin;
    let length = delta.length();
    let direction = if length < 1.0e-5 {
        Vector3::default()
    } else {
        delta.normalize()
    };
    for i in 1..(length.floor() as i32 + 7) {
        let point = origin + direction * f64::from(i);
        let particle = CSonicExplosion {
            position: point.to_f32_lossy(),
        };
        for player in world.players.load().iter() {
            if !super::in_particle_range(player, point) {
                continue;
            }
            if let Some(client) = player.client.bedrock() {
                if let Ok(bytes) = client.serialize_packet(&particle) {
                    client.try_enqueue_packet_data(bytes);
                }
                if !current() {
                    return;
                }
            } else {
                player.spawn_particle(point, Vector3::default(), 0.0, 1, Particle::SonicBoom);
            }
        }
    }
    if !current() {
        return;
    }
    super::bedrock_sound(entity, "sonic_boom");
    if !current() {
        return;
    }
    mob.play_entity_sound(Sound::EntityWardenSonicBoom, 3.0, 1.0);
    if current()
        && mob.can_attack(target)
        && in_range(mob, target)
        && target.damage_with_context(
            target,
            10.0,
            DamageType::SONIC_BOOM,
            None,
            Some(mob),
            Some(mob),
        )
        && current()
        && let Some(living) = target.get_living_entity()
    {
        let factor = 1.0 - living.get_attribute_value(&Attributes::KNOCKBACK_RESISTANCE);
        target.push_by(Vector3::new(
            direction.x * KNOCKBACK_HORIZONTAL * factor,
            direction.y * KNOCKBACK_VERTICAL * factor,
            direction.z * KNOCKBACK_HORIZONTAL * factor,
        ));
    }
}
