use std::sync::Arc;

use pumpkin_data::attributes::Attributes;

use super::super::BrainTick;
use super::super::memory::{MemoryModuleId, types};
use super::{Sensor, is_entity_attackable, is_entity_targetable};
use crate::entity::EntityBase;
use crate::entity::player::Player;

const REQUIRES: [MemoryModuleId; 4] = [
    types::NEAREST_PLAYERS.id(),
    types::NEAREST_VISIBLE_PLAYER.id(),
    types::NEAREST_VISIBLE_ATTACKABLE_PLAYER.id(),
    types::NEAREST_VISIBLE_ATTACKABLE_PLAYERS.id(),
];

pub struct PlayerSensor;

impl Sensor for PlayerSensor {
    fn requires(&self) -> &'static [MemoryModuleId] {
        &REQUIRES
    }

    fn do_tick(&mut self, tick: &mut BrainTick<'_>) {
        let living = &tick.mob.get_mob_entity().living_entity;
        let position = living.entity.pos.load();
        let follow_range = living.get_attribute_value(&Attributes::FOLLOW_RANGE);
        let distance = |player: &Arc<Player>| {
            position.squared_distance_to_vec(&player.get_entity().pos.load())
        };
        let follow_range_sq = follow_range * follow_range;
        let pad = follow_range + 1.0;
        let registry = tick.world.players.load_full();
        let mut players: Vec<Arc<Player>> = Vec::new();
        tick.world.entity_index.for_each_player_in_xz(
            &registry,
            position.x - pad,
            position.x + pad,
            position.z - pad,
            position.z + pad,
            |player| {
                if !player.is_spectator() && distance(player) < follow_range_sq {
                    crate::world::entity_islands::check_reached(player.entity_id());
                    players.push(player.clone());
                }
            },
        );
        players.sort_by(|a, b| distance(a).total_cmp(&distance(b)));
        tick.state.set(types::NEAREST_PLAYERS, players.clone());

        let ctx = tick.visibility();
        let visible: Vec<Arc<Player>> = players
            .into_iter()
            .filter(|player| is_entity_targetable(&ctx, player.as_ref()))
            .collect();
        let attackable: Vec<Arc<Player>> = visible
            .iter()
            .filter(|player| is_entity_attackable(&ctx, player.as_ref()))
            .cloned()
            .collect();
        tick.state
            .set_optional(types::NEAREST_VISIBLE_PLAYER, visible.first().cloned());
        tick.state.set_optional(
            types::NEAREST_VISIBLE_ATTACKABLE_PLAYER,
            attackable.first().cloned(),
        );
        tick.state
            .set(types::NEAREST_VISIBLE_ATTACKABLE_PLAYERS, attackable);
    }
}
