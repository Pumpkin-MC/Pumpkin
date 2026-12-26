use std::sync::Arc;

use pumpkin_data::Block;
use pumpkin_data::block_properties::CampfireLikeProperties;
use pumpkin_data::entity::EntityType;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_util::math::position::{BlockPos, OutwardIterator};

use super::super::BrainTick;
use super::super::memory::{MemoryModuleId, types};
use super::Sensor;
use crate::entity::EntityBase;
use crate::entity::ageable::AgeableMob;
use crate::entity::living::LivingEntity;
use crate::entity::mob::piglin_ai::PiglinAi;
use crate::world::World;

const REQUIRES: [MemoryModuleId; 12] = [
    types::NEAREST_VISIBLE_LIVING_ENTITIES.id(),
    types::NEAREST_LIVING_ENTITIES.id(),
    types::NEAREST_VISIBLE_NEMESIS.id(),
    types::NEAREST_TARGETABLE_PLAYER_NOT_WEARING_GOLD.id(),
    types::NEAREST_PLAYER_HOLDING_WANTED_ITEM.id(),
    types::NEAREST_VISIBLE_HUNTABLE_HOGLIN.id(),
    types::NEAREST_VISIBLE_BABY_HOGLIN.id(),
    types::NEAREST_VISIBLE_ADULT_PIGLINS.id(),
    types::NEARBY_ADULT_PIGLINS.id(),
    types::VISIBLE_ADULT_PIGLIN_COUNT.id(),
    types::VISIBLE_ADULT_HOGLIN_COUNT.id(),
    types::NEAREST_REPELLENT.id(),
];

pub struct PiglinSpecificSensor;

impl PiglinSpecificSensor {
    #[must_use]
    pub fn find_nearest_repellent(world: &World, origin: BlockPos) -> Option<BlockPos> {
        OutwardIterator::new(origin, 8, 4, 8).find(|pos| {
            let (block, state) = world.get_block_and_state(pos);
            let is_repellent = block.has_tag(&tag::Block::MINECRAFT_PIGLIN_REPELLENTS);
            if is_repellent && block.id == Block::SOUL_CAMPFIRE.id {
                CampfireLikeProperties::from_state_id(state.id).lit
            } else {
                is_repellent
            }
        })
    }

    #[must_use]
    pub fn is_adult_piglin(entity: &Arc<dyn EntityBase>) -> bool {
        let entity_type = entity.get_entity().entity_type;
        entity_type == &EntityType::PIGLIN_BRUTE
            || (entity_type == &EntityType::PIGLIN
                && !entity
                    .get_living_entity()
                    .is_some_and(LivingEntity::is_baby))
    }
}

fn nearby_adult_piglins(tick: &BrainTick<'_>) -> Vec<Arc<dyn EntityBase>> {
    tick.state
        .get(types::NEAREST_LIVING_ENTITIES)
        .map(|entities| {
            entities
                .iter()
                .filter(|entity| PiglinSpecificSensor::is_adult_piglin(entity))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn is_nemesis(entity_type: &EntityType) -> bool {
    entity_type == &EntityType::WITHER_SKELETON || entity_type == &EntityType::WITHER
}

pub struct PiglinBruteSpecificSensor;

impl Sensor for PiglinBruteSpecificSensor {
    fn requires(&self) -> &'static [MemoryModuleId] {
        const REQUIRED: [MemoryModuleId; 3] = [
            types::NEAREST_VISIBLE_LIVING_ENTITIES.id(),
            types::NEAREST_VISIBLE_NEMESIS.id(),
            types::NEARBY_ADULT_PIGLINS.id(),
        ];
        &REQUIRED
    }

    fn do_tick(&mut self, tick: &mut BrainTick<'_>) {
        let nemesis = tick
            .state
            .get(types::NEAREST_VISIBLE_LIVING_ENTITIES)
            .and_then(|visible| {
                visible.find_closest(&tick.visibility(), |entity| {
                    is_nemesis(entity.get_entity().entity_type)
                })
            });
        let nearby = nearby_adult_piglins(tick);
        tick.state
            .set_optional(types::NEAREST_VISIBLE_NEMESIS, nemesis);
        tick.state.set(types::NEARBY_ADULT_PIGLINS, nearby);
    }
}

impl Sensor for PiglinSpecificSensor {
    fn requires(&self) -> &'static [MemoryModuleId] {
        &REQUIRES
    }

    fn do_tick(&mut self, tick: &mut BrainTick<'_>) {
        let origin = tick.mob.get_entity().block_pos.load();
        tick.state.set_optional(
            types::NEAREST_REPELLENT,
            Self::find_nearest_repellent(tick.world, origin),
        );

        let mut nemesis = None;
        let mut huntable_hoglin = None;
        let mut baby_hoglin = None;
        let mut zombified = None;
        let mut player_not_wearing_gold = None;
        let mut player_holding_wanted_item = None;
        let mut visible_adult_hoglin_count = 0i32;
        let mut visible_adult_piglins = Vec::new();

        {
            let ctx = tick.visibility();
            if let Some(visible) = tick.state.get(types::NEAREST_VISIBLE_LIVING_ENTITIES) {
                for entity in visible.find_all(&ctx, |_| true) {
                    let entity_type = entity.get_entity().entity_type;
                    if let Some(hoglin) = entity.get_mob().and_then(|mob| mob.as_hoglin()) {
                        if hoglin.is_baby() {
                            if baby_hoglin.is_none() {
                                baby_hoglin = Some(Arc::clone(entity));
                            }
                        } else {
                            visible_adult_hoglin_count += 1;
                            if huntable_hoglin.is_none() && hoglin.can_be_hunted() {
                                huntable_hoglin = Some(Arc::clone(entity));
                            }
                        }
                    } else if Self::is_adult_piglin(entity) {
                        visible_adult_piglins.push(Arc::clone(entity));
                    } else if entity_type == &EntityType::PLAYER {
                        if let Some(player) =
                            tick.world.get_player_by_id(entity.get_entity().entity_id)
                        {
                            if player_not_wearing_gold.is_none()
                                && !PiglinAi::is_wearing_safe_armor(&player.living_entity)
                                && tick.mob.can_attack(player.as_ref())
                            {
                                player_not_wearing_gold = Some(Arc::clone(&player));
                            }
                            if player_holding_wanted_item.is_none()
                                && !player.is_spectator()
                                && PiglinAi::is_player_holding_loved_item(&player)
                            {
                                player_holding_wanted_item = Some(player);
                            }
                        }
                    } else if nemesis.is_none() && is_nemesis(entity_type) {
                        nemesis = Some(Arc::clone(entity));
                    } else if zombified.is_none() && PiglinAi::is_zombified(entity_type) {
                        zombified = Some(Arc::clone(entity));
                    }
                }
            }
        }

        let nearby_adult_piglins = nearby_adult_piglins(tick);
        let visible_adult_piglin_count = visible_adult_piglins.len() as i32;
        tick.state
            .set_optional(types::NEAREST_VISIBLE_NEMESIS, nemesis);
        tick.state
            .set_optional(types::NEAREST_VISIBLE_HUNTABLE_HOGLIN, huntable_hoglin);
        tick.state
            .set_optional(types::NEAREST_VISIBLE_BABY_HOGLIN, baby_hoglin);
        tick.state
            .set_optional(types::NEAREST_VISIBLE_ZOMBIFIED, zombified);
        tick.state.set_optional(
            types::NEAREST_TARGETABLE_PLAYER_NOT_WEARING_GOLD,
            player_not_wearing_gold,
        );
        tick.state.set_optional(
            types::NEAREST_PLAYER_HOLDING_WANTED_ITEM,
            player_holding_wanted_item,
        );
        tick.state
            .set(types::NEARBY_ADULT_PIGLINS, nearby_adult_piglins);
        tick.state
            .set(types::NEAREST_VISIBLE_ADULT_PIGLINS, visible_adult_piglins);
        tick.state.set(
            types::VISIBLE_ADULT_PIGLIN_COUNT,
            visible_adult_piglin_count,
        );
        tick.state.set(
            types::VISIBLE_ADULT_HOGLIN_COUNT,
            visible_adult_hoglin_count,
        );
    }
}
