use super::BlockEntity;
use super::sculk_sensor::SensorVibration;
use crate::world::{World, game_event::GameEventListener};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use std::sync::Arc;
use std::sync::Mutex;

pub struct CalibratedSculkSensorBlockEntity {
    pub position: BlockPos,
    vibration: SensorVibration,
    pub last_vibration_frequency: Mutex<i32>,
}

impl BlockEntity for CalibratedSculkSensorBlockEntity {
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
            vibration: SensorVibration::new(position, 16, Some(nbt)),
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
            vibration: SensorVibration::new(position, 16, None),
            last_vibration_frequency: Mutex::new(0),
        }
    }
}
