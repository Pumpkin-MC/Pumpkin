use std::sync::Arc;
use std::sync::atomic::Ordering;

use pumpkin_protocol::bedrock::client::set_actor_data::{
    MetadataValue, SyncedActorDataList, entity_data_key,
};

use super::{AbstractBoat, BEDROCK_PADDLE_IMPULSE, BoatDriver};
use crate::entity::EntityBase;

const ROW_TIME_KEYS: [u32; 2] = [
    entity_data_key::ROW_TIME_LEFT,
    entity_data_key::ROW_TIME_RIGHT,
];
const ROW_TIME_WRAP: f32 = 1000.0;

impl AbstractBoat {
    pub(super) fn tick_bedrock_row_time(
        &self,
        paddles: Option<[f32; 2]>,
        sampled_driver: Option<BoatDriver>,
    ) {
        let current_driver = self.driver_state();
        let paddles = if sampled_driver == current_driver {
            paddles.unwrap_or_else(|| {
                if current_driver.is_some_and(|driver| !driver.bedrock) {
                    [
                        self.left_paddle_moving.load(Ordering::Relaxed),
                        self.right_paddle_moving.load(Ordering::Relaxed),
                    ]
                    .map(|active| if active { 3.0 } else { 0.0 })
                } else {
                    [0.0; 2]
                }
            })
        } else {
            [0.0; 2]
        };
        let previous = self.bedrock_row_time.load();
        let next = std::array::from_fn(|i| {
            if paddles[i] == 0.0 {
                return 0.0;
            }
            let time = previous[i] + paddles[i] * BEDROCK_PADDLE_IMPULSE;
            if time > ROW_TIME_WRAP {
                time - ROW_TIME_WRAP
            } else {
                time
            }
        });
        let repair = self
            .bedrock_row_time_needs_repair
            .swap(false, Ordering::Relaxed);
        if !repair && next.map(f32::to_bits) == previous.map(f32::to_bits) {
            return;
        }

        self.bedrock_row_time.store(next);
        let mut metadata = SyncedActorDataList::new();
        for ((key, before), after) in ROW_TIME_KEYS.into_iter().zip(previous).zip(next) {
            if repair || before.to_bits() != after.to_bits() {
                metadata.set(key, MetadataValue::Float(after));
            }
        }
        let hull = self.get_entity();
        let world = hull.world.load_full();
        let motion_epoch = hull.vehicle_motion_epoch();
        hull.send_guarded_bedrock_actor_data(&world, metadata, || {
            let is_current = !hull.is_removed()
                && hull.vehicle_motion_epoch() == motion_epoch
                && Arc::ptr_eq(&world, &hull.world.load())
                && self.driver_state() == current_driver
                && self.bedrock_row_time.load().map(f32::to_bits) == next.map(f32::to_bits);
            if !is_current {
                self.bedrock_row_time_needs_repair
                    .store(true, Ordering::Relaxed);
            }
            is_current.then_some(())
        });
    }

    pub(super) fn add_bedrock_row_time_metadata(&self, metadata: &mut SyncedActorDataList) {
        for (key, time) in ROW_TIME_KEYS.into_iter().zip(self.bedrock_row_time.load()) {
            metadata.set(key, MetadataValue::Float(time));
        }
    }
}
