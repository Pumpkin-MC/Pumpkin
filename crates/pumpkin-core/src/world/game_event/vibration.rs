use super::GameEventContext;
use crate::entity::{EntityBase, player::advancement::trigger::AdvancementTrigger};
use crate::net::ClientPlatform;
use crate::world::World;
use pumpkin_data::{
    BlockDirection,
    game_event::GameEvent,
    tag::{self, Taggable},
};
use pumpkin_data::{game_event::PositionSourceType, particle::Particle};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::bedrock::client::level_event::{CVibrationSignal, VibrationTarget};
use pumpkin_protocol::{codec::var_int::VarInt, java::client::play::CParticle};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

pub const PARTICLE_SEND_DISTANCE: f64 = 32.0;

#[derive(Clone)]
pub struct VibrationInfo {
    pub(crate) event: GameEvent,
    pub(crate) distance: f32,
    pub(crate) pos: Vector3<f64>,
    pub(crate) source: Option<Uuid>,
    pub(crate) projectile_owner: Option<Uuid>,
    pub(crate) entity: Option<Arc<dyn crate::entity::EntityBase>>,
}

impl VibrationInfo {
    pub(crate) fn from_context(
        event: GameEvent,
        pos: Vector3<f64>,
        destination: Vector3<f64>,
        context: &GameEventContext<'_>,
    ) -> Self {
        Self {
            event,
            pos,
            distance: (pos - destination).length() as f32,
            source: context
                .source_entity
                .map(|source| source.get_entity().entity_uuid),
            projectile_owner: context
                .source_entity
                .filter(|source| source.get_projectile_owner().is_some())
                .and_then(EntityBase::get_owner_entity)
                .map(|owner| owner.get_entity().entity_uuid),
            entity: context.captured_source.clone(),
        }
    }

    pub(crate) fn source_entity(&self, world: &World) -> Option<Arc<dyn EntityBase>> {
        self.entity
            .clone()
            .or_else(|| self.source.and_then(|id| world.get_entity_by_uuid(id)))
    }

    fn read_nbt(nbt: &NbtCompound) -> Option<Self> {
        let event = GameEvent::from_name(nbt.get_string("game_event")?)?;
        let distance = nbt.get_float("distance")?;
        let pos = nbt.get_list("pos")?;
        if pos.len() != 3 || !distance.is_finite() || distance < 0.0 {
            return None;
        }
        let pos = Vector3::new(
            pos[0].extract_double()?,
            pos[1].extract_double()?,
            pos[2].extract_double()?,
        );
        if !pos.x.is_finite() || !pos.y.is_finite() || !pos.z.is_finite() {
            return None;
        }
        Some(Self {
            event,
            distance,
            pos,
            source: nbt.get_uuid("source"),
            projectile_owner: nbt.get_uuid("projectile_owner"),
            entity: None,
        })
    }

    fn write_nbt(&self) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        nbt.put_string("game_event", format!("minecraft:{}", self.event.name()));
        nbt.put_float("distance", self.distance);
        nbt.put_list(
            "pos",
            vec![
                NbtTag::Double(self.pos.x),
                NbtTag::Double(self.pos.y),
                NbtTag::Double(self.pos.z),
            ],
        );
        if let Some(source) = self.source {
            nbt.put_uuid("source", source);
        }
        if let Some(owner) = self.projectile_owner {
            nbt.put_uuid("projectile_owner", owner);
        }
        nbt
    }
}

#[derive(Default)]
pub struct VibrationData {
    pub(crate) current: Option<VibrationInfo>,
    pub(crate) candidate: Option<(VibrationInfo, i64)>,
    pub(crate) delay: i32,
    pub(crate) reload_particle: bool,
}

impl VibrationData {
    // Forced steps can enter the selector while another vibration is travelling.
    pub(crate) fn offer(&mut self, info: VibrationInfo, time: i64) {
        if self.candidate.as_ref().is_none_or(|(previous, tick)| {
            *tick == time
                && (info.distance < previous.distance
                    || (info.distance == previous.distance
                        && info.event.vibration_frequency() > previous.event.vibration_frequency()))
        }) {
            self.candidate = Some((info, time));
        }
    }

    pub(crate) fn tick(
        &mut self,
        time: i64,
        destination: Vector3<f64>,
        can_receive: impl FnOnce() -> bool,
        mut send_particle: impl FnMut(Vector3<f64>, i32) -> bool,
    ) -> bool {
        if self.current.is_none()
            && self
                .candidate
                .as_ref()
                // World age restarts at zero. A future selection belongs to the
                // previous session, while this tick's window must remain open.
                .is_some_and(|(_, tick)| *tick != time)
            && let Some((event, _)) = self.candidate.take()
        {
            self.delay = event.distance.floor() as i32;
            send_particle(event.pos, self.delay);
            self.current = Some(event);
        }
        let Some(event) = &self.current else {
            self.reload_particle = false;
            return false;
        };
        if self.reload_particle {
            let initial = event.distance.floor() as i32;
            // Zero-duration signals have no remaining particle path.
            if initial == 0
                || send_particle(
                    event.pos.lerp(
                        &destination,
                        1.0 - f64::from(self.delay) / f64::from(initial),
                    ),
                    self.delay,
                )
            {
                self.reload_particle = false;
            }
        }
        self.delay = (self.delay - 1).max(0);
        self.delay == 0 && can_receive()
    }

    pub(crate) fn read_nbt(nbt: &NbtCompound) -> Self {
        let Some(selector) = nbt.get_compound("selector") else {
            return Self::default();
        };
        let Some(tick) = selector.get_long("tick") else {
            return Self::default();
        };
        let delay = nbt.get_int("event_delay").unwrap_or(0);
        if delay < 0 {
            return Self::default();
        }
        Self {
            current: nbt.get_compound("event").and_then(VibrationInfo::read_nbt),
            candidate: selector
                .get_compound("event")
                .and_then(VibrationInfo::read_nbt)
                .map(|event| (event, tick)),
            delay,
            reload_particle: true,
        }
    }

    pub(crate) fn write_nbt(&self) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        if let Some(event) = &self.current {
            nbt.put_compound("event", event.write_nbt());
        }
        let mut selector = NbtCompound::new();
        selector.put_long(
            "tick",
            self.candidate.as_ref().map_or(-1, |(_, tick)| *tick),
        );
        if let Some((event, _)) = &self.candidate {
            selector.put_compound("event", event.write_nbt());
        }
        nbt.put_compound("selector", selector);
        nbt.put_int("event_delay", self.delay);
        nbt
    }
}

pub fn is_valid_vibration(
    event: GameEvent,
    context: &GameEventContext<'_>,
    listenable: &tag::Tag,
    can_trigger_avoid_vibration: bool,
) -> bool {
    if !listenable.values().contains(event.name()) {
        return false;
    }
    if let Some(source) = context.source_entity {
        if source.is_spectator() {
            return false;
        }
        if source.is_stepping_carefully()
            && tag::GameEvent::MINECRAFT_IGNORE_VIBRATIONS_SNEAKING
                .values()
                .contains(event.name())
        {
            if can_trigger_avoid_vibration && let Some(player) = source.get_player() {
                player.trigger_advancement(AdvancementTrigger::AvoidVibration);
            }
            return false;
        }
        if source.dampens_vibrations() {
            return false;
        }
    }
    !context.affected_state.is_some_and(|state| {
        pumpkin_data::Block::from_state_id(state.id)
            .has_tag(&tag::Block::MINECRAFT_DAMPENS_VIBRATIONS)
    })
}

pub fn is_occluded(world: &World, origin: Vector3<f64>, destination: Vector3<f64>) -> bool {
    let from = BlockPos::floored_v(origin).to_centered_f64();
    let to = BlockPos::floored_v(destination).to_centered_f64();
    BlockDirection::all().iter().all(|direction| {
        let nudged_source = from + direction.to_offset().to_f64() * f64::from(1.0e-5f32);
        pumpkin_world::clip::traverse_blocks(nudged_source, to, |pos| {
            world
                .get_block(pos)
                .has_tag(&tag::Block::MINECRAFT_OCCLUDES_VIBRATION_SIGNALS)
                .then_some(())
        })
        .is_some()
    })
}

pub fn last_damaging_entity(source: &Arc<dyn EntityBase>) -> Option<Arc<dyn EntityBase>> {
    use crate::entity::decoration::{
        armor_stand::ArmorStandEntity, item_frame::ItemFrameEntity, leash_knot::LeashKnotEntity,
        painting::PaintingEntity,
    };
    let entity = source.cast_any();
    let damage = entity
        .downcast_ref::<ArmorStandEntity>()
        .and_then(|stand| {
            let time = stand.get_entity().world.load().get_world_age();
            stand
                .last_damage
                .get()
                .filter(|damage| time.saturating_sub(damage.time) <= 40)
        })
        .or_else(|| entity.downcast_ref::<ItemFrameEntity>()?.last_damage.get())
        .or_else(|| entity.downcast_ref::<PaintingEntity>()?.last_damage.get())
        .or_else(|| entity.downcast_ref::<LeashKnotEntity>()?.last_damage.get());
    damage.map_or_else(|| Some(source.clone()), |damage| damage.cause.clone())
}

fn adjacent_chunks_ticking(position: BlockPos, world: &World) -> bool {
    let chunk = position.chunk_position();
    let active = world
        .active_chunks
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    (chunk.x - 1..=chunk.x + 1).all(|x| {
        (chunk.y - 1..=chunk.y + 1).all(|z| {
            let pos = Vector2::new(x, z);
            active.contains(&pos) && world.level.is_chunk_loaded(&pos)
        })
    })
}

fn particle(position: BlockPos, world: &World, origin: Vector3<f64>, delay: i32) -> bool {
    let mut payload = Vec::new();
    if VarInt(PositionSourceType::Block.to_id())
        .encode(&mut payload)
        .is_err()
    {
        return false;
    }
    payload.extend_from_slice(&position.as_long().to_be_bytes());
    if VarInt(delay).encode(&mut payload).is_err() {
        return false;
    }
    let packet = CParticle::new(
        false,
        false,
        origin,
        Vector3::new(0.0, 0.0, 0.0),
        0.0,
        1,
        VarInt(i32::from(Particle::Vibration.to_id())),
        &payload,
    );
    let mut sent = false;
    for player in world.players.load().iter() {
        if player
            .get_entity()
            .block_pos
            .load()
            .to_centered_f64()
            .squared_distance_to_vec(&origin)
            < PARTICLE_SEND_DISTANCE * PARTICLE_SEND_DISTANCE
        {
            sent |= match player.client.as_ref() {
                ClientPlatform::Java(client) => client
                    .serialize_packet(&packet)
                    .is_ok_and(|bytes| client.try_enqueue_packet_data(bytes)),
                ClientPlatform::Bedrock(client) => client
                    .serialize_packet(&CVibrationSignal {
                        origin: origin.to_f32_lossy(),
                        target: VibrationTarget::Position(
                            position.to_centered_f64().to_f32_lossy(),
                        ),
                        travel_ticks: delay,
                    })
                    .is_ok_and(|bytes| client.try_enqueue_packet_data(bytes)),
                ClientPlatform::SimulatedPlayer(_) => false,
            };
        }
    }
    sent
}
pub fn tick_block_listener(
    world: &World,
    position: BlockPos,
    listener: &Mutex<VibrationData>,
    dirty: &AtomicBool,
    receive: impl FnOnce(VibrationInfo),
) {
    let time = world.get_world_age();
    let mut data = listener
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if data.current.is_none() && data.candidate.is_none() {
        data.reload_particle = false;
        return;
    }
    let selecting = data.current.is_none();
    let old_delay = data.delay;
    let mut particles = Vec::new();
    let arrived = data.tick(
        time,
        position.to_centered_f64(),
        || true,
        |pos, delay| {
            particles.push((pos, delay));
            false
        },
    );
    let reload = data.reload_particle;
    let event = if arrived { data.current.clone() } else { None };
    let changed = (selecting && data.current.is_some()) || (!arrived && old_delay != data.delay);
    drop(data);
    if changed {
        dirty.store(true, Ordering::Relaxed);
    }
    let mut sent = false;
    for (pos, delay) in particles {
        sent = particle(position, world, pos, delay);
    }
    if reload && sent {
        listener
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reload_particle = false;
    }
    if let Some(event) = event
        && adjacent_chunks_ticking(position, world)
    {
        receive(event);
        listener
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current = None;
        dirty.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sculk_sensor_restored_selector_observes_the_local_clock() {
        let target = Vector3::new(0.5, 64.5, 0.5);
        let offer = |distance| {
            VibrationInfo::from_context(
                GameEvent::Step,
                target.add_raw(distance, 0.0, 0.0),
                target,
                &GameEventContext::new(None, None),
            )
        };
        let mut data = VibrationData::default();
        data.offer(offer(4.0), 72_000);
        let saved = data.write_nbt();
        let mut same_tick = VibrationData::read_nbt(&saved);
        same_tick.offer(offer(2.0), 72_000);
        assert!(!same_tick.tick(72_000, target, || true, |_, _| true));
        assert!(same_tick.current.is_none());
        assert!(!same_tick.tick(72_001, target, || true, |_, _| true));
        assert_eq!(same_tick.delay, 1);

        let mut restarted = VibrationData::read_nbt(&saved);
        restarted.offer(offer(1.0), 0);
        let mut sends = Vec::new();
        assert!(!restarted.tick(
            0,
            target,
            || true,
            |_, delay| {
                sends.push(delay);
                true
            }
        ));
        // Java sends the initial particle and then attempts the saved reload.
        assert_eq!(sends, [4, 4]);
        assert_eq!(restarted.delay, 3);
        assert!(restarted.candidate.is_none());
    }

    #[test]
    fn sculk_sensor_zero_tick_reload_preserves_delivery() {
        let target = Vector3::new(0.5, 64.5, 0.5);
        let origin = Vector3::new(0.5, 64.75, 0.5);
        let mut data = VibrationData::default();
        data.offer(
            VibrationInfo::from_context(
                GameEvent::Step,
                origin,
                target,
                &GameEventContext::new(None, None),
            ),
            1,
        );
        let mut restored = VibrationData::read_nbt(&data.write_nbt());
        let mut visible = Vec::new();
        // Vanilla's zero-duration reload computes 0/0. No recipient is in range
        // of a non-finite position, but the original send still reaches them.
        let mut send = |pos: Vector3<f64>, delay| {
            assert!(pos.x.is_finite() && pos.y.is_finite() && pos.z.is_finite());
            if pos.squared_distance_to_vec(&target)
                < PARTICLE_SEND_DISTANCE * PARTICLE_SEND_DISTANCE
            {
                visible.push((pos, delay));
                return true;
            }
            false
        };
        assert!(!restored.tick(2, target, || false, &mut send));
        let mut pending = VibrationData::read_nbt(&restored.write_nbt());
        assert!(pending.tick(3, target, || true, &mut send));
        assert_eq!(visible, [(origin, 0)]);
        assert_eq!(pending.current.unwrap().event, GameEvent::Step);
    }
}
