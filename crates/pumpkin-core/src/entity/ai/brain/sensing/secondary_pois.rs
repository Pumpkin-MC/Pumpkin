use pumpkin_data::dimension::Dimension;

use crate::entity::passive::villager::VillagerEntity;

use super::super::BrainTick;
use super::super::memory::{GlobalPos, MemoryModuleId, types};
use super::Sensor;

const REQUIRES: [MemoryModuleId; 1] = [types::SECONDARY_JOB_SITE.id()];

pub struct SecondaryPoiSensor;

impl Sensor for SecondaryPoiSensor {
    fn requires(&self) -> &'static [MemoryModuleId] {
        &REQUIRES
    }

    fn do_tick(&mut self, tick: &mut BrainTick<'_>) {
        let Some(villager) = tick.mob.cast_any().downcast_ref::<VillagerEntity>() else {
            return;
        };
        let profession = villager
            .villager_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .profession_enum();
        let secondary_poi = profession.secondary_poi();
        if secondary_poi.is_empty() {
            tick.state.erase(types::SECONDARY_JOB_SITE.id());
            return;
        }
        let Some(dimension) = Dimension::from_name(tick.world.dimension.minecraft_name) else {
            return;
        };
        let center = tick.mob.get_entity().block_pos.load();
        let min_cx = (center.0.x - 4) >> 4;
        let max_cx = (center.0.x + 4) >> 4;
        let min_sy = (center.0.y - 2) >> 4;
        let max_sy = (center.0.y + 2) >> 4;
        let min_cz = (center.0.z - 4) >> 4;
        let max_cz = (center.0.z + 4) >> 4;
        let mut any_matching_section = false;
        'section_check: for cx in min_cx..=max_cx {
            for cz in min_cz..=max_cz {
                let found = tick
                    .world
                    .level
                    .read_chunk_sync(
                        &pumpkin_util::math::vector2::Vector2::new(cx, cz),
                        |chunk| {
                            let blocks = chunk
                                .section
                                .block_sections
                                .read()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let min_section_y = chunk.section.min_y >> 4;
                            for sy in min_sy..=max_sy {
                                let Ok(idx) = usize::try_from(sy - min_section_y) else {
                                    continue;
                                };
                                if blocks.get(idx).is_some_and(|palette| {
                                    palette.contains_matching(|state| {
                                        let block = pumpkin_data::Block::from_state_id(state);
                                        secondary_poi.contains(&block)
                                    })
                                }) {
                                    return true;
                                }
                            }
                            false
                        },
                    )
                    .unwrap_or(false);
                if found {
                    any_matching_section = true;
                    break 'section_check;
                }
            }
        }
        if !any_matching_section {
            tick.state.erase(types::SECONDARY_JOB_SITE.id());
            return;
        }
        let mut job_sites = Vec::new();
        for x in -4..=4 {
            for y in -2..=2 {
                for z in -4..=4 {
                    let pos = center.add(x, y, z);
                    let block = tick.world.get_block(&pos);
                    if secondary_poi.contains(&block) {
                        job_sites.push(GlobalPos::new(dimension, pos));
                    }
                }
            }
        }
        if job_sites.is_empty() {
            tick.state.erase(types::SECONDARY_JOB_SITE.id());
        } else {
            tick.state.set(types::SECONDARY_JOB_SITE, job_sites);
        }
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::Block;
    use pumpkin_data::villager::VillagerProfession;

    #[test]
    fn professions_expose_their_secondary_poi_blocks() {
        assert!(
            VillagerProfession::Farmer
                .secondary_poi()
                .contains(&&Block::FARMLAND)
        );
        assert!(VillagerProfession::Armorer.secondary_poi().is_empty());
    }
}
