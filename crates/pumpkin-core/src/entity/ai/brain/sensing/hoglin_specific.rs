use std::sync::Arc;

use pumpkin_data::entity::EntityType;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_util::math::position::OutwardIterator;

use super::super::BrainTick;
use super::super::memory::{MemoryModuleId, types};
use super::Sensor;
use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;
use crate::entity::mob::hoglin_ai::{
    REPELLENT_DETECTION_RANGE_HORIZONTAL, REPELLENT_DETECTION_RANGE_VERTICAL,
};

const REQUIRES: [MemoryModuleId; 6] = [
    types::NEAREST_VISIBLE_LIVING_ENTITIES.id(),
    types::NEAREST_REPELLENT.id(),
    types::NEAREST_VISIBLE_ADULT_PIGLIN.id(),
    types::NEAREST_VISIBLE_ADULT_HOGLINS.id(),
    types::VISIBLE_ADULT_PIGLIN_COUNT.id(),
    types::VISIBLE_ADULT_HOGLIN_COUNT.id(),
];

pub struct HoglinSpecificSensor;

impl Sensor for HoglinSpecificSensor {
    fn requires(&self) -> &'static [MemoryModuleId] {
        &REQUIRES
    }

    fn do_tick(&mut self, tick: &mut BrainTick<'_>) {
        let repellent = OutwardIterator::new(
            tick.mob.get_entity().block_pos.load(),
            REPELLENT_DETECTION_RANGE_HORIZONTAL,
            REPELLENT_DETECTION_RANGE_VERTICAL,
            REPELLENT_DETECTION_RANGE_HORIZONTAL,
        )
        .find(|pos| {
            tick.world
                .get_block(pos)
                .has_tag(&tag::Block::MINECRAFT_HOGLIN_REPELLENTS)
        });
        tick.state.set_optional(types::NEAREST_REPELLENT, repellent);

        let mut adult_piglin = None;
        let mut adult_piglin_count = 0i32;
        let mut adult_hoglins: Vec<Arc<dyn EntityBase>> = Vec::new();
        {
            let ctx = tick.visibility();
            if let Some(visible) = tick.state.get(types::NEAREST_VISIBLE_LIVING_ENTITIES) {
                for entity in visible.find_all(&ctx, |entity| {
                    let entity_type = entity.get_entity().entity_type;
                    (entity_type == &EntityType::PIGLIN || entity_type == &EntityType::HOGLIN)
                        && !entity
                            .get_living_entity()
                            .is_some_and(LivingEntity::is_baby)
                }) {
                    if entity.get_entity().entity_type == &EntityType::PIGLIN {
                        adult_piglin_count += 1;
                        if adult_piglin.is_none() {
                            adult_piglin = Some(Arc::clone(entity));
                        }
                    } else {
                        adult_hoglins.push(Arc::clone(entity));
                    }
                }
            }
        }

        let adult_hoglin_count = adult_hoglins.len() as i32;
        tick.state
            .set_optional(types::NEAREST_VISIBLE_ADULT_PIGLIN, adult_piglin);
        tick.state
            .set(types::NEAREST_VISIBLE_ADULT_HOGLINS, adult_hoglins);
        tick.state
            .set(types::VISIBLE_ADULT_PIGLIN_COUNT, adult_piglin_count);
        tick.state
            .set(types::VISIBLE_ADULT_HOGLIN_COUNT, adult_hoglin_count);
    }
}
