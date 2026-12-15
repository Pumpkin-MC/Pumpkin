use std::sync::{Arc, Mutex};

use pumpkin_data::{Block, game_event::GameEvent};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::{
    block::blocks::redstone::sculk_sensor::SculkSensorBlock,
    world::{
        World,
        game_event::{GameEventContext, is_vibration_occluded, redstone_strength_for_distance},
    },
};

use super::BlockEntity;

/// Vanilla `SculkSensorBlockEntity.VibrationUser.LISTENER_RANGE`.
const SCULK_SENSOR_LISTENER_RANGE: i32 = 8;

#[derive(Clone, Copy)]
struct VibrationCandidate {
    event: GameEvent,
    distance: f32,
    origin: Vector3<f64>,
    tick: i64,
}

#[derive(Clone, Copy)]
struct ActiveVibration {
    event: GameEvent,
    origin: Vector3<f64>,
    travel_time_in_ticks: i32,
}

#[derive(Default)]
pub(super) struct VibrationListenerState {
    candidate: Option<VibrationCandidate>,
    current: Option<ActiveVibration>,
}

impl VibrationListenerState {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "vanilla VibrationInfo stores distance as f32"
    )]
    pub(super) fn handle_game_event(
        &mut self,
        world: &World,
        sensor_pos: BlockPos,
        listener_radius: i32,
        is_calibrated: bool,
        event: GameEvent,
        source_position: Vector3<f64>,
    ) {
        if self.current.is_some() {
            return;
        }
        let frequency = event.vibration_frequency();
        if frequency == 0 {
            return;
        }
        let source_block = BlockPos::floored_v(source_position);
        if source_block == sensor_pos
            && matches!(event, GameEvent::BlockDestroy | GameEvent::BlockPlace)
        {
            return;
        }
        if !SculkSensorBlock::can_activate(world, &sensor_pos, is_calibrated) {
            return;
        }
        if is_calibrated {
            let calibrated_freq = SculkSensorBlock::calibrated_input_strength(world, &sensor_pos);
            if calibrated_freq > 0 && calibrated_freq != frequency {
                return;
            }
        }

        let dest = sensor_pos.to_centered_f64();
        let distance = source_position
            .squared_distance_to(dest.x, dest.y, dest.z)
            .sqrt();
        if distance > f64::from(listener_radius) {
            return;
        }
        if is_vibration_occluded(world, source_position, dest) {
            return;
        }

        let tick = world.get_world_age();
        let distance_f32 = distance as f32;
        let should_replace = match self.candidate {
            None => true,
            Some(prev) if prev.tick != tick => false,
            Some(prev) if distance_f32 < prev.distance => true,
            Some(prev) if distance_f32 > prev.distance => false,
            Some(prev) => frequency > prev.event.vibration_frequency(),
        };
        if should_replace {
            self.candidate = Some(VibrationCandidate {
                event,
                distance: distance_f32,
                origin: source_position,
                tick,
            });
        }
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "vanilla calculateTravelTimeInTicks floors distance to i32"
    )]
    pub(super) fn tick_and_take_arrived(
        &mut self,
        world_age: i64,
        sensor_pos: BlockPos,
        listener_radius: i32,
    ) -> Option<(u8, u8)> {
        if self.current.is_none()
            && let Some(candidate) = self.candidate
            && candidate.tick < world_age
        {
            self.current = Some(ActiveVibration {
                event: candidate.event,
                origin: candidate.origin,
                travel_time_in_ticks: candidate.distance.floor() as i32,
            });
            self.candidate = None;
        }

        if let Some(active) = &mut self.current {
            active.travel_time_in_ticks = (active.travel_time_in_ticks - 1).max(0);
            if active.travel_time_in_ticks <= 0 {
                let arrived = *active;
                self.current = None;
                let origin_block = BlockPos::floored_v(arrived.origin);
                let block_distance = (f64::from(origin_block.squared_distance(&sensor_pos))).sqrt();
                let power = redstone_strength_for_distance(block_distance as f32, listener_radius);
                let frequency = arrived.event.vibration_frequency();
                return Some((power, frequency));
            }
        }
        None
    }
}

pub struct SculkSensorBlockEntity {
    pub position: BlockPos,
    pub last_vibration_frequency: Mutex<i32>,
    vibration: Mutex<VibrationListenerState>,
}

impl BlockEntity for SculkSensorBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn handle_game_event(
        &self,
        world: &World,
        event: GameEvent,
        context: &GameEventContext<'_>,
        source_position: Vector3<f64>,
    ) {
        if crate::world::vibration::dampens_vibrations(context) {
            return;
        }
        self.vibration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .handle_game_event(
                world,
                self.position,
                SCULK_SENSOR_LISTENER_RANGE,
                false,
                event,
                source_position,
            );
    }

    fn tick(&self, world: &Arc<World>) {
        let arrived = self
            .vibration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .tick_and_take_arrived(
                world.get_world_age(),
                self.position,
                SCULK_SENSOR_LISTENER_RANGE,
            );
        if let Some((power, frequency)) = arrived {
            SculkSensorBlock::activate(
                world,
                &self.position,
                &Block::SCULK_SENSOR,
                power,
                frequency,
            );
        }
    }

    fn from_nbt(nbt: &pumpkin_nbt::compound::NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let last_vibration_frequency = nbt.get_int("last_vibration_frequency").unwrap_or(0);
        Self {
            position,
            last_vibration_frequency: Mutex::new(last_vibration_frequency),
            vibration: Mutex::new(VibrationListenerState::default()),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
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
            last_vibration_frequency: Mutex::new(0),
            vibration: Mutex::new(VibrationListenerState::default()),
        }
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn both_sensors_ignore_carpet_placement_but_hear_stone()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{
            block::{
                blocks::redstone::sculk_sensor::SculkSensorBlock,
                entities::{
                    BlockEntity, calibrated_sculk_sensor::CalibratedSculkSensorBlockEntity,
                    sculk_sensor::SculkSensorBlockEntity,
                },
            },
            entity::ai::test_support,
            world::game_event::GameEventContext,
        };
        use pumpkin_data::{Block, game_event::GameEvent};
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let mut results = Vec::new();
        for calibrated in [false, true] {
            let (block, listener): (_, Box<dyn BlockEntity>) = if calibrated {
                (
                    &Block::CALIBRATED_SCULK_SENSOR,
                    Box::new(CalibratedSculkSensorBlockEntity::new(pos)),
                )
            } else {
                (
                    &Block::SCULK_SENSOR,
                    Box::new(SculkSensorBlockEntity::new(pos)),
                )
            };
            world.set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
            assert!(SculkSensorBlock::can_activate(&world, &pos, calibrated));
            for placed in [&Block::WHITE_CARPET, &Block::STONE] {
                listener.handle_game_event(
                    &world,
                    GameEvent::BlockPlace,
                    &GameEventContext::new(None, Some(placed.default_state)),
                    pos.up().to_centered_f64(),
                );
                for _ in 0..3 {
                    world.level_time.lock().unwrap().world_age += 1;
                    listener.tick(&world);
                }
                results.push(SculkSensorBlock::can_activate(&world, &pos, calibrated));
            }
        }
        assert_eq!(results, [true, false, true, false]);
        Ok(())
    }
}
