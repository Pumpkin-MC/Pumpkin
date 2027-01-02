//! Synchronous worlds can tick independent player groups in parallel.
//! Pushes and pickups still follow roster order.

use super::{World, entity_islands};
use crate::entity::{EntityBase, player::Player};
use pumpkin_data::{
    data_component_impl::{EquipmentSlot, KineticWeaponImpl, MapIdImpl},
    effect::StatusEffect,
    item::Item,
};
use pumpkin_world::chunk_system::ChunkPos;
use rustc_hash::FxHashMap;
use std::sync::{Arc, PoisonError, atomic::Ordering::Relaxed};

// A tripwire can connect players three chunks apart.
const CONTACT_RADIUS: i32 = 3;

#[derive(Default)]
pub(super) struct PlayerTickGroups {
    pub(super) readers: Vec<usize>,
    pub(super) local: Vec<Vec<usize>>,
    pub(super) serial: Vec<usize>,
}

impl PlayerTickGroups {
    pub(super) fn collect(world: &Arc<World>, players: &[Arc<Player>]) -> Self {
        let _cache = entity_islands::ContactSectionCacheGuard::new();
        let mut sections = FxHashMap::default();
        let mut active = Vec::with_capacity(players.len());
        let mut writers = FxHashMap::default();
        let mut serial = None;
        for (index, player) in players.iter().enumerate() {
            if !world.can_tick_player(player, false) {
                continue;
            }
            let chunk = player.get_entity().chunk_pos.load();
            let slot = active.len();
            active.push((index, chunk));

            let mut mining = false;
            for (pending, position) in [
                (&player.mining, &player.mining_pos),
                (&player.has_delayed_destroy, &player.delayed_destroy_pos),
            ] {
                if pending.load(Relaxed) {
                    mining = true;
                    let target = position
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .chunk_position();
                    writers.insert(target, *serial.get_or_insert(slot));
                }
            }
            if mining || needs_serial_tick(player) {
                writers.insert(chunk, *serial.get_or_insert(slot));
                continue;
            }

            let has_boots = !player
                .living_entity
                .entity_equipment
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&EquipmentSlot::FEET)
                .is_empty();
            if player.living_entity.is_dead_or_dying()
                || has_boots
                || entity_islands::area_may_change_blocks_on_contact(
                    world,
                    &player.get_entity().bounding_box.load(),
                    &mut sections,
                )
            {
                writers.entry(chunk).or_insert(slot);
            }
        }
        Self::group(active, &writers, serial)
    }

    fn group(
        players: Vec<(usize, ChunkPos)>,
        writers: &FxHashMap<ChunkPos, usize>,
        serial: Option<usize>,
    ) -> Self {
        if writers.is_empty() {
            return Self {
                readers: players.into_iter().map(|(index, _)| index).collect(),
                ..Self::default()
            };
        }

        // Writers that share a reader must stay in roster order with that reader.
        let mut sets = entity_islands::DisjointSets::new(players.len());
        let mut neighbors = FxHashMap::default();
        for &(_, chunk) in &players {
            neighbors.entry(chunk).or_insert_with(|| {
                let mut first = None;
                for dx in -CONTACT_RADIUS..=CONTACT_RADIUS {
                    for dz in -CONTACT_RADIUS..=CONTACT_RADIUS {
                        let pos = ChunkPos::new(chunk.x + dx, chunk.y + dz);
                        if let Some(&writer) = writers.get(&pos) {
                            if let Some(other) = first {
                                sets.union(writer, other);
                            } else {
                                first = Some(writer);
                            }
                        }
                    }
                }
                first
            });
        }

        let mut groups = Self::default();
        let mut local = FxHashMap::default();
        let serial = serial.map(|writer| sets.find(writer));
        for (index, chunk) in players {
            if let Some(writer) = neighbors[&chunk] {
                let group = sets.find(writer);
                if Some(group) == serial {
                    groups.serial.push(index);
                } else {
                    local.entry(group).or_insert_with(Vec::new).push(index);
                }
            } else {
                groups.readers.push(index);
            }
        }
        groups.local = local.into_values().collect();
        groups
    }
}

fn needs_serial_tick(player: &Player) -> bool {
    let living = &player.living_entity;
    let item_use_time = living.item_use_time.load(Relaxed);
    let active_world_item_use = item_use_time == 1
        || (item_use_time > 0
            && living
                .item_in_use
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .is_some_and(|stack| {
                    stack.item == &Item::BRUSH
                        || stack.get_data_component::<KineticWeaponImpl>().is_some()
                }));
    let has_world_effect = {
        let effects = living
            .active_effects
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        !effects.is_empty()
            && (effects.contains_key(&StatusEffect::RAID_OMEN)
                || effects.contains_key(&StatusEffect::BAD_OMEN)
                || effects.contains_key(&StatusEffect::WIND_CHARGED)
                || effects.contains_key(&StatusEffect::WEAVING)
                || effects.contains_key(&StatusEffect::OOZING)
                || effects.contains_key(&StatusEffect::INFESTED))
    };
    player.camera_target_id.load().is_some()
        || player.is_sleeping()
        || living.auto_spin_attack_ticks.load(Relaxed) > 0
        || active_world_item_use
        || has_world_effect
        || pumpkin_util::Hand::all().iter().any(|&hand| {
            player
                .inventory()
                .get_stack_in_hand(hand)
                .get_data_component::<MapIdImpl>()
                .is_some()
        })
        || !entity_islands::links_of(player).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_filled_map_in_either_hand_requires_a_serial_tick()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::{dimension::Dimension, item_stack::ItemStack};

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "MapHolder")?;
        for hand in pumpkin_util::Hand::all() {
            assert!(!needs_serial_tick(&player));
            let mut map = ItemStack::new(1, &Item::FILLED_MAP);
            map.set_data_component(MapIdImpl { id: 1 });
            player.inventory().set_stack_in_hand(hand, map);
            assert!(needs_serial_tick(&player));
            player
                .inventory()
                .set_stack_in_hand(hand, ItemStack::EMPTY.clone());
        }
        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn a_reader_joins_both_writers_in_roster_order() {
        // The reader in chunk 3 links the serial writer in 0 to the local writer in 6.
        for chunks in [[0, 3, 6, 9, 12, 15], [15, 12, 9, 6, 3, 0]] {
            let positions = chunks.map(|x| ChunkPos::new(x, 0));
            let serial = positions.iter().position(|p| p.x == 0);
            let players = positions.into_iter().enumerate().collect();
            let writers = positions
                .into_iter()
                .enumerate()
                .filter(|(_, pos)| matches!(pos.x, 0 | 6 | 9 | 12))
                .map(|(slot, chunk)| (chunk, slot))
                .collect();
            let groups = PlayerTickGroups::group(players, &writers, serial);
            assert_eq!(groups.serial, [0, 1, 2, 3, 4, 5]);
            assert!(groups.local.is_empty());
            assert!(groups.readers.is_empty());
        }
    }

    #[test]
    fn disconnected_writers_keep_separate_turns_and_skip_absent_players() {
        let pos = |x| ChunkPos::new(x, 0);
        let players = vec![
            (0, pos(0)),
            (2, pos(3)),
            (3, pos(7)),
            (4, pos(10)),
            (5, pos(14)),
            (6, pos(20)),
        ];
        let mut writers = FxHashMap::default();
        writers.insert(pos(0), 0);
        writers.insert(pos(10), 3);
        writers.insert(pos(20), 5);
        let mut groups = PlayerTickGroups::group(players, &writers, Some(5));
        groups.local.sort_unstable();
        assert_eq!(groups.serial, [6]);
        assert_eq!(groups.local, [vec![0, 2], vec![3, 4]]);
        assert_eq!(groups.readers, [5]);
    }
}
