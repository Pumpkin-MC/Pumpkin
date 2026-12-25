use std::sync::PoisonError;

use pumpkin_data::tag::{self, Taggable};
use pumpkin_util::{
    math::{position::BlockPos, vector3::Vector3},
    random::{RandomImpl, xoroshiro128::Xoroshiro},
};

use super::{AbstractBoat, BEDROCK_BOAT_ORIGIN_Y, physics::BoatStatus};
use crate::entity::EntityBase;

pub(super) struct BedrockBoatWave {
    phase: f64,
    random: Xoroshiro,
}

impl BedrockBoatWave {
    pub(super) const fn new(seed: u64) -> Self {
        Self {
            phase: 0.0,
            random: Xoroshiro::from_seed(seed),
        }
    }

    fn advance(&mut self, horizontal_speed: f32) -> f64 {
        const BIG_WAVE_PROBABILITY: f32 = 0.03;
        const BIG_WAVE_SPEED: f64 = 10.0;
        let mut speed = 1.0 + 30.0 * f64::from(horizontal_speed);
        if self.random.next_f32() <= BIG_WAVE_PROBABILITY {
            speed *= BIG_WAVE_SPEED;
        }
        // Bedrock rounds the step to float before adding it to the double clock.
        self.phase += f64::from((speed * f64::from(0.05f32)) as f32);
        self.phase
    }
}

#[derive(Clone, Copy)]
pub(super) struct BedrockBoatSurface {
    water_block_y: i32,
    motion_epoch: u64,
    height: f32,
    vertical_speed: f32,
}

impl AbstractBoat {
    pub(super) fn tick_bedrock_surface(&self, status: BoatStatus) {
        let hull = self.get_entity();
        let velocity = hull.velocity.load().to_f32_lossy();
        #[expect(
            clippy::imprecise_flops,
            reason = "Match Bedrock's float multiply, add and square root order."
        )]
        let horizontal_speed = (velocity.x * velocity.x + velocity.z * velocity.z).sqrt();
        // The hull's buoyancy clock advances in air and on land as well as in water.
        let phase = self
            .bedrock_wave
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .advance(horizontal_speed);
        if status != BoatStatus::InWater || self.surface_bubble_contact.load().is_some() {
            self.bedrock_surface.store(None);
            return;
        }
        let pos = hull.pos.load();
        let water = BlockPos::floored(pos.x, self.water_level.load().ceil() - 1.0, pos.z);
        let world = hull.world.load();
        let (fluid, state) = world.get_fluid_and_fluid_state(&water);
        if !fluid.has_tag(&tag::Fluid::MINECRAFT_WATER)
            || !state.is_source
            || hull.bounding_box.load().min.y
                >= f64::from(water.0.y as f32 + world.get_fluid_height(&water, fluid, &state))
        {
            self.bedrock_surface.store(None);
            return;
        }

        let motion_epoch = hull.vehicle_motion_epoch();
        let mut surface = self
            .bedrock_surface
            .load()
            .filter(|surface| {
                surface.motion_epoch == motion_epoch && surface.water_block_y == water.0.y
            })
            .unwrap_or(BedrockBoatSurface {
                water_block_y: water.0.y,
                motion_epoch,
                height: (pos.y + BEDROCK_BOAT_ORIGIN_Y - f64::from(water.0.y)) as f32,
                vertical_speed: 0.0,
            });
        let wave = (phase.sin() as f32 + 1.0) * 0.035;
        let depth = ((1.0 - surface.height) * 0.9 + 0.1).clamp(0.0, 1.0);
        let lift = (depth - wave - 0.1) * 0.15;
        surface.vertical_speed = lift.min(surface.vertical_speed * 0.7 + 0.05);
        surface.height += surface.vertical_speed;
        self.bedrock_surface.store(Some(surface));
    }

    pub(super) fn bedrock_surface_position(&self) -> Vector3<f64> {
        let hull = self.get_entity();
        let pos = hull.pos.load();
        let wave_y = self
            .bedrock_surface
            .load()
            .filter(|surface| surface.motion_epoch == hull.vehicle_motion_epoch())
            .map_or(pos.y + BEDROCK_BOAT_ORIGIN_Y, |surface| {
                f64::from(surface.water_block_y) + f64::from(surface.height)
            });
        Vector3::new(pos.x, wave_y, pos.z)
    }
}

#[cfg(test)]
mod tests {
    use super::BedrockBoatWave;

    #[test]
    fn resting_boat_wave_uses_both_native_phase_steps() {
        let mut wave = BedrockBoatWave::new(17);
        let mut previous = 0.0;
        let mut ordinary = false;
        let mut accelerated = false;
        for _ in 0..256 {
            let phase = wave.advance(0.0);
            let step = phase - previous;
            if step == f64::from(0.05f32) {
                ordinary = true;
            } else {
                assert_eq!(step, 0.5);
                accelerated = true;
            }
            previous = phase;
        }
        assert!(ordinary && accelerated);
    }
}
