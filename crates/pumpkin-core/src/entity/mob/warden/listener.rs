use std::sync::{Arc, MutexGuard};

use pumpkin_data::{
    entity::EntityStatus,
    game_event::{GameEvent, PositionSourceType},
    particle::Particle,
    sound::Sound,
    tag,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::{
    bedrock::{
        packets::client::level_event::{CVibrationSignal, VibrationTarget},
        types::ActorEventID,
    },
    codec::var_int::VarInt,
    java::client::play::CParticle,
};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use super::{WardenEntity, anger::ANGRY};
use crate::{
    entity::{EntityBase, ai::brain::memory::types},
    net::ClientPlatform,
    world::{
        World,
        game_event::{GameEventContext, GameEventListener},
        vibration::{self, VibrationData, VibrationInfo},
    },
};

#[derive(Default)]
pub(super) struct Listener {
    data: VibrationData,
    generation: u64,
    ticking: bool,
    before_delivery: Option<NbtCompound>,
}

impl GameEventListener for WardenEntity {
    fn listener_position(&self) -> Vector3<f64> {
        self.get_entity().pos.load() + Vector3::new(0.0, f64::from(self.eye_offset), 0.0)
    }

    fn listener_radius(&self) -> i32 {
        16
    }

    fn handle_game_event(
        &self,
        world: &World,
        event: GameEvent,
        context: &GameEventContext<'_>,
        pos: Vector3<f64>,
    ) -> bool {
        if self.listener().data.current.is_some()
            || !vibration::is_valid_vibration(
                event,
                context,
                &tag::GameEvent::MINECRAFT_WARDEN_CAN_LISTEN,
                true,
            )
            || self.mob_entity.is_no_ai()
            || self.mob_entity.living_entity.is_dead_or_dying()
            || self.underground()
            || self.mob_entity.with_brain(self, |brain| {
                brain.has_memory_value(types::VIBRATION_COOLDOWN.id())
            })
        {
            return false;
        }
        let block = BlockPos::floored_v(pos);
        let destination = self.listener_position();
        if !world
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_block(block.0.x, block.0.z)
            || context.source_entity.is_some_and(|source| {
                source.get_living_entity().is_some() && !self.can_target_entity(source)
            })
            || vibration::is_occluded(world, pos, destination)
        {
            return false;
        }
        let info = VibrationInfo::from_context(event, pos, destination, context);
        let mut listener = self.listener();
        if listener.data.current.is_some() {
            return false;
        }
        listener.data.offer(info, world.get_world_age());
        true
    }
}

impl WardenEntity {
    fn listener(&self) -> MutexGuard<'_, Listener> {
        self.listener
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn restore_listener(&self, nbt: &NbtCompound) {
        let data = nbt
            .get_compound("listener")
            .map(VibrationData::read_nbt)
            .unwrap_or_default();
        let mut listener = self.listener();
        *listener = Listener {
            data,
            generation: listener.generation.wrapping_add(1),
            ..Listener::default()
        };
    }

    pub(super) fn save_listener(&self, nbt: &mut NbtCompound) {
        self.mob_entity.with_brain(self, |brain| {
            let listener = self.listener();
            if let Some(snapshot) = &listener.before_delivery {
                for key in ["Brain", "anger", "listener"] {
                    if let Some(value) = snapshot.get(key) {
                        nbt.put(key, value.clone());
                    }
                }
                return;
            }
            nbt.put_compound("Brain", brain.pack().into_nbt());
            self.anger().write(nbt);
            nbt.put_compound("listener", listener.data.write_nbt());
        });
    }

    pub(super) fn tick_listener(&self) {
        let entity = self.get_entity();
        let world = entity.world.load_full();
        let mut particles = Vec::new();
        let (generation, ready) = {
            let mut listener = self.listener();
            if listener.ticking {
                return;
            }
            listener.ticking = true;
            let ready = listener.data.tick(
                world.get_world_age(),
                self.listener_position(),
                || true,
                |origin, delay| {
                    particles.push((origin, delay));
                    false
                },
            );
            (listener.generation, ready)
        };
        // A newly selected event can also have a reload request. Only the
        // result of the last (reload) send acknowledges that request.
        let mut sent = false;
        for (origin, delay) in particles {
            sent = self.send_particle(&world, origin, delay);
        }
        let event = {
            let mut listener = self.listener();
            if listener.generation != generation {
                return;
            }
            if sent {
                listener.data.reload_particle = false;
            }
            if !ready || entity.is_removed() || !Arc::ptr_eq(&world, &entity.world.load()) {
                listener.ticking = false;
                return;
            }
            listener.data.current.clone()
        };
        if let Some(event) = event
            && !self.mob_entity.living_entity.is_dead_or_dying()
        {
            let owner = self.mob_entity.with_brain(self, |brain| {
                let mut listener = self.listener();
                if listener.generation != generation {
                    return None;
                }
                // Reentrant saves must recover either the whole pending event or its
                // committed effects, even when a plugin saves during anger dispatch.
                let mut snapshot = NbtCompound::new();
                snapshot.put_compound("Brain", brain.pack().into_nbt());
                self.anger().write(&mut snapshot);
                snapshot.put_compound("listener", listener.data.write_nbt());
                listener.before_delivery = Some(snapshot);
                brain.set_with_expiry(types::VIBRATION_COOLDOWN, (), 40);
                Some(brain.identity())
            });
            if let Some(owner) = owner {
                self.receive(&world, &event, || {
                    !entity.is_removed()
                        && Arc::ptr_eq(&world, &entity.world.load())
                        && self
                            .mob_entity
                            .with_brain(self, |brain| brain.has_identity(&owner))
                        && self.listener().generation == generation
                });
            }
        }
        let mut listener = self.listener();
        if listener.generation == generation {
            listener.data.current = None;
            listener.before_delivery = None;
            listener.ticking = false;
        }
    }

    fn receive(&self, world: &World, event: &VibrationInfo, current: impl Fn() -> bool) {
        let entity = self.get_entity();
        let source = event.source_entity(world);
        let owner = source
            .as_ref()
            .and_then(|source| source.get_projectile_owner()?.get(world))
            .or_else(|| {
                event
                    .projectile_owner
                    .and_then(|id| world.get_entity_by_uuid(id))
            });
        world.send_entity_status(
            entity,
            EntityStatus::TendrilsShiver,
            ActorEventID::VibrationDetected,
        );
        if !current() {
            return;
        }
        self.play_entity_sound(
            Sound::EntityWardenTendrilClicks,
            5.0,
            self.mob_entity.living_entity.get_pitch(),
        );
        if !current() {
            return;
        }
        let mut pos = BlockPos::floored_v(event.pos);
        let mut responsible = source;
        if let Some(owner) = &owner {
            if (entity.pos.load() - owner.get_entity().pos.load()).length_squared() < 30.0 * 30.0 {
                let recent = self.mob_entity.with_brain(self, |brain| {
                    brain.has_memory_value(types::RECENT_PROJECTILE.id())
                });
                if recent && self.can_target_entity(owner.as_ref()) {
                    pos = owner.get_entity().block_pos.load();
                }
                self.increase_anger(owner, if recent { 35 } else { 10 }, true);
            }
            if !current() {
                return;
            }
            self.mob_entity.with_brain(self, |brain| {
                brain.set_with_expiry(types::RECENT_PROJECTILE, (), 100);
            });
        } else if let Some(source) = &responsible {
            if let Some(attacker) = vibration::last_damaging_entity(source) {
                responsible = Some(attacker);
            }
            if let Some(target) = &responsible {
                self.increase_anger(target, 35, true);
            }
        }
        if current() && self.active_anger() < ANGRY {
            let active = self.anger().active_entity(self);
            if owner.is_some()
                || active.is_none_or(|active| {
                    responsible
                        .as_ref()
                        .is_some_and(|target| Arc::ptr_eq(target, &active))
                })
            {
                self.disturb(pos);
            }
        }
    }

    fn send_particle(&self, world: &World, pos: Vector3<f64>, delay: i32) -> bool {
        let mut payload = Vec::new();
        if VarInt(PositionSourceType::Entity.to_id())
            .encode(&mut payload)
            .is_err()
            || VarInt(self.get_entity().entity_id)
                .encode(&mut payload)
                .is_err()
        {
            return false;
        }
        payload.extend_from_slice(&self.eye_offset.to_be_bytes());
        if VarInt(delay).encode(&mut payload).is_err() {
            return false;
        }
        let packet = CParticle::new(
            false,
            false,
            pos,
            Vector3::default(),
            0.0,
            1,
            VarInt(i32::from(Particle::Vibration.to_id())),
            &payload,
        );
        let id = self.get_entity().entity_id;
        let nearby = |player: &crate::entity::player::Player| super::in_particle_range(player, pos);
        let mut sent = false;
        for player in world.players.load().iter() {
            if let ClientPlatform::Java(client) = player.client.as_ref()
                && nearby(player)
            {
                sent |= client.try_send_packet(&packet);
            }
        }
        if let Some(tracked) = world.entity_tracker.get_tracked_entity(id)
            && std::ptr::eq(tracked.entity.get_entity(), self.get_entity())
        {
            // BDS uses attachment 3 on the actor identified by AddActor's signed ID.
            let signal = CVibrationSignal {
                origin: pos.to_f32_lossy(),
                target: VibrationTarget::Actor {
                    unique_id: i64::from(id),
                    attachment: 3,
                },
                travel_ticks: delay,
            };
            sent |= tracked.send_warden_vibration(&signal, nearby);
        }
        sent
    }
}
