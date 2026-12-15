use std::sync::{Arc, Mutex};

use pumpkin_data::{Block, game_event::GameEvent};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::{
    block::blocks::redstone::sculk_sensor::SculkSensorBlock,
    world::{World, game_event::GameEventContext},
};

use super::{BlockEntity, sculk_sensor::VibrationListenerState};

/// Vanilla `CalibratedSculkSensorBlockEntity.VibrationUser.getListenerRadius()`.
const CALIBRATED_SCULK_SENSOR_LISTENER_RANGE: i32 = 16;

pub struct CalibratedSculkSensorBlockEntity {
    pub position: BlockPos,
    pub last_vibration_frequency: Mutex<i32>,
    vibration: Mutex<VibrationListenerState>,
}

impl BlockEntity for CalibratedSculkSensorBlockEntity {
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
                CALIBRATED_SCULK_SENSOR_LISTENER_RANGE,
                true,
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
                CALIBRATED_SCULK_SENSOR_LISTENER_RANGE,
            );
        if let Some((power, frequency)) = arrived {
            SculkSensorBlock::activate(
                world,
                &self.position,
                &Block::CALIBRATED_SCULK_SENSOR,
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
        if let Ok(freq) = self.last_vibration_frequency.lock() {
            nbt.put_int("last_vibration_frequency", *freq);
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

impl CalibratedSculkSensorBlockEntity {
    pub const ID: &'static str = "minecraft:calibrated_sculk_sensor";
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            last_vibration_frequency: Mutex::new(0),
            vibration: Mutex::new(VibrationListenerState::default()),
        }
    }
}
