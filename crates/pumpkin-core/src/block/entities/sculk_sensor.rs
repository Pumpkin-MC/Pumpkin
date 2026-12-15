use super::BlockEntity;
use crate::world::{World, game_event::GameEventListener};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use std::sync::Arc;
use std::sync::Mutex;

pub struct SculkSensorBlockEntity {
    pub position: BlockPos,
    vibration: SensorVibration,
    pub last_vibration_frequency: Mutex<i32>,
}

impl BlockEntity for SculkSensorBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &pumpkin_nbt::compound::NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let last_vibration_frequency = nbt.get_int("last_vibration_frequency").unwrap_or(0);
        Self {
            position,
            vibration: SensorVibration::new(position, 8, Some(nbt)),
            last_vibration_frequency: Mutex::new(last_vibration_frequency),
        }
    }

    fn game_event_listener(&self) -> Option<&dyn GameEventListener> {
        Some(&self.vibration)
    }

    fn tick(&self, world: &Arc<World>) {
        self.vibration.tick(world);
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.vibration.save(nbt);
        if let Ok(last_vibration_frequency) = self.last_vibration_frequency.lock() {
            nbt.put_int("last_vibration_frequency", *last_vibration_frequency);
        }
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        nbt.put_int(
            "last_vibration_frequency",
            *self.last_vibration_frequency.try_lock().ok()?,
        );
        Some(nbt)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl SculkSensorBlockEntity {
    pub const ID: &'static str = "minecraft:sculk_sensor";
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            vibration: SensorVibration::new(position, 8, None),
            last_vibration_frequency: Mutex::new(0),
        }
    }
}

use crate::block::blocks::redstone::sculk_sensor::SculkSensorBlock;
use crate::entity::EntityBase;
use crate::world::{
    game_event::GameEventContext,
    vibration::{self, VibrationData, VibrationInfo},
};
use pumpkin_data::{
    game_event::{GameEvent, PositionSourceType},
    particle::Particle,
    tag,
};
use pumpkin_protocol::{codec::var_int::VarInt, java::client::play::CParticle};
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use std::sync::PoisonError;

pub(super) struct SensorVibration {
    position: BlockPos,
    radius: i32,
    data: Mutex<VibrationData>,
}

impl GameEventListener for SensorVibration {
    fn listener_position(&self) -> Vector3<f64> {
        self.position.to_centered_f64()
    }

    fn listener_radius(&self) -> i32 {
        self.radius
    }

    fn handle_game_event(
        &self,
        world: &World,
        event: GameEvent,
        context: &GameEventContext<'_>,
        origin: Vector3<f64>,
    ) -> bool {
        if !tag::GameEvent::MINECRAFT_VIBRATIONS
            .0
            .contains(&event.name())
            || !vibration::valid_source(event, context)
            || (matches!(event, GameEvent::BlockPlace | GameEvent::BlockDestroy)
                && BlockPos::floored_v(origin) == self.position)
            || !SculkSensorBlock::accepts(world, &self.position, event.vibration_frequency())
            || vibration::is_occluded(world, origin, self.listener_position())
        {
            return false;
        }
        let time = world.get_world_age();
        let distance = (origin - self.listener_position()).length() as f32;
        let mut data = self.data.lock().unwrap_or_else(PoisonError::into_inner);
        if data.current.is_some()
            || data.candidate.as_ref().is_some_and(|(previous, tick)| {
                *tick != time
                    || distance > previous.distance
                    || (distance == previous.distance
                        && event.vibration_frequency() <= previous.event.vibration_frequency())
            })
        {
            return false;
        }
        data.candidate = Some((
            VibrationInfo {
                event,
                distance,
                pos: origin,
                source: context
                    .source_entity
                    .map(|entity| entity.get_entity().entity_uuid),
                projectile_owner: None,
            },
            time,
        ));
        true
    }
}

impl SensorVibration {
    pub(super) fn new(position: BlockPos, radius: i32, nbt: Option<&NbtCompound>) -> Self {
        let data = nbt
            .and_then(|tag| tag.get_compound("listener"))
            .map(VibrationData::read_nbt)
            .unwrap_or_default();
        Self {
            position,
            radius,
            data: Mutex::new(data),
        }
    }

    pub(super) fn save(&self, nbt: &mut NbtCompound) {
        let data = self.data.lock().unwrap_or_else(PoisonError::into_inner);
        nbt.put_compound("listener", data.write_nbt());
    }

    fn surrounded_by_ticking_chunks(&self, world: &World) -> bool {
        let center = self.position.chunk_position();
        let active = world
            .active_chunks
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        (-1..=1).all(|dx| {
            (-1..=1).all(|dz| active.contains(&Vector2::new(center.x + dx, center.y + dz)))
        })
    }

    pub(super) fn tick(&self, world: &Arc<World>) {
        let mut data = self.data.lock().unwrap_or_else(PoisonError::into_inner);
        // Java packet observers run on the writer. Count successful enqueues so a
        // restored vibration can retry next tick when nobody is in range yet.
        if !data.tick(
            world.get_world_age(),
            self.listener_position(),
            || self.surrounded_by_ticking_chunks(world),
            |origin, delay| self.send_particle(world, origin, delay),
        ) {
            return;
        }
        let event = data.current.take();
        drop(data);
        if let Some(event) = event
            && let Some(live) = world.get_block_entity(&self.position)
            && live
                .game_event_listener()
                .is_some_and(|listener| std::ptr::addr_eq(listener, self as &dyn GameEventListener))
        {
            let distance = (self
                .position
                .squared_distance(&BlockPos::floored_v(event.pos))
                as f32)
                .sqrt();
            let power = (15 - (15.0 / self.radius as f32 * distance).floor() as i32).max(1) as u8;
            let source = event.source.and_then(|id| world.get_entity_by_uuid(id));
            SculkSensorBlock::activate(
                world,
                &self.position,
                world.get_block(&self.position),
                power,
                event.event.vibration_frequency(),
                source.as_deref(),
            );
        }
    }

    fn send_particle(&self, world: &World, origin: Vector3<f64>, delay: i32) -> bool {
        let mut payload = Vec::new();
        if VarInt(PositionSourceType::Block.to_id())
            .encode(&mut payload)
            .is_err()
        {
            return false;
        }
        payload.extend_from_slice(&self.position.as_long().to_be_bytes());
        if VarInt(delay).encode(&mut payload).is_err() {
            return false;
        }
        let packet = CParticle::new(
            false,
            false,
            origin,
            Vector3::default(),
            0.0,
            1,
            VarInt(i32::from(Particle::Vibration.to_id())),
            &payload,
        );
        let mut sent = false;
        for player in world.players.load().iter() {
            if let Some(client) = player.client.java()
                && std::ptr::eq(player.world().as_ref(), world)
                && player
                    .get_entity()
                    .block_pos
                    .load()
                    .to_centered_f64()
                    .squared_distance_to_vec(&origin)
                    < vibration::PARTICLE_SEND_DISTANCE.powi(2)
            {
                sent |= client.try_send_packet(&packet);
            }
        }
        sent
    }
}
