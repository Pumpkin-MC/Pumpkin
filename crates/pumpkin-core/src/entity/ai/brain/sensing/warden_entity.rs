use super::super::BrainTick;
use super::super::memory::{MemoryModuleId, types};
use super::{NearestLivingEntitySensor, Sensor};

pub(super) struct WardenEntitySensor;

impl Sensor for WardenEntitySensor {
    fn requires(&self) -> &'static [MemoryModuleId] {
        const REQUIRES: &[MemoryModuleId] = &[
            types::NEAREST_LIVING_ENTITIES.id(),
            types::NEAREST_VISIBLE_LIVING_ENTITIES.id(),
            types::NEAREST_ATTACKABLE.id(),
        ];
        REQUIRES
    }

    fn do_tick(&mut self, tick: &mut BrainTick<'_>) {
        NearestLivingEntitySensor.do_tick(tick);
        let nearest = tick
            .state
            .get(types::NEAREST_LIVING_ENTITIES)
            .and_then(|entities| {
                let closest = |player| {
                    entities.iter().find(|e| {
                        e.get_player().is_some() == player && tick.mob.can_attack(e.as_ref())
                    })
                };
                closest(true).or_else(|| closest(false))
            })
            .cloned();
        tick.state.set_optional(types::NEAREST_ATTACKABLE, nearest);
    }
}
