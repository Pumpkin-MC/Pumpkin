use pumpkin_util::math::vector2::Vector2;
use std::{num::NonZero, sync::Arc};

use pumpkin_protocol::{
    bedrock::client::network_chunk_publisher_update::CNetworkChunkPublisherUpdate,
    java::client::play::CCenterChunk, packet::Packet,
};
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;

use crate::{
    entity::{EntityBase, player::Player},
    net::ClientPlatform,
    world::World,
};

pub fn get_view_distance(player: &Player) -> NonZero<u8> {
    let fallback = NonZero::new(2).unwrap_or(NonZero::<u8>::MIN);
    let Some(server) = player.world().server.upgrade() else {
        return fallback;
    };
    let max_view_distance = match player.client.as_ref() {
        ClientPlatform::Java(_) => server.advanced_config.networking.java.view_distance,
        ClientPlatform::Bedrock(_) => server.advanced_config.networking.bedrock.view_distance,
        ClientPlatform::SimulatedPlayer(_) => fallback,
    };
    player
        .config
        .load()
        .view_distance
        .clamp(fallback, max_view_distance)
}

// Checks if the target chunk is within Chebyshev distance (L_infinity) of the center chunk.
#[must_use]
#[inline]
pub fn is_within_chebyshev_distance(
    center: Vector2<i32>,
    target: Vector2<i32>,
    distance: i32,
) -> bool {
    (target.x - center.x).abs().max((target.y - center.y).abs()) <= distance
}

#[allow(clippy::too_many_lines)]
pub fn update_position(player: &Arc<Player>) {
    if matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_)) {
        return;
    }
    let entity = &player.get_entity();
    let new_chunk_center = entity.chunk_pos.load();

    // Vanilla `ChunkMap.move` -> re-pair on every move, not only on a view change.
    let world = player.world();
    world.entity_tracker.update_player_position(player, &world);

    let view_distance = get_view_distance(player);
    let new_cylindrical = Cylindrical::new(new_chunk_center, view_distance);

    if player.watched_section.load() == new_cylindrical {
        return;
    }

    let lock_current_view = || {
        let sender = player
            .chunk_sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (!entity.is_removed()
            && player
                .client
                .java()
                .is_none_or(|client| client.world_transfers.is_empty())
            && entity.chunk_pos.load() == new_chunk_center
            && Arc::ptr_eq(&player.world(), &world)
            && get_view_distance(player) == view_distance)
            .then_some(sender)
    };

    // Bedrock packet handlers can call back into the player synchronously.
    if let ClientPlatform::Bedrock(client) = player.client.as_ref()
        && let Ok(data) = client.serialize_packet(&CNetworkChunkPublisherUpdate::new(
            entity.block_pos.load(),
            u32::from(view_distance.get()) * 16,
        ))
    {
        client.try_enqueue_packet_data_filtering(
            data,
            |_| lock_current_view(),
            |extra| {
                let stale = crate::net::bedrock::split_raw_packet(&extra).is_some_and(|(id, _)| {
                    i32::from(id) == CNetworkChunkPublisherUpdate::PACKET_ID
                });
                (!stale).then_some(extra)
            },
        );
    }

    let Some(mut sender) = lock_current_view() else {
        return;
    };
    let old_cylindrical = player.watched_section.load();
    if old_cylindrical == new_cylindrical {
        return;
    }

    if let Some(client) = player.client.java() {
        client.try_send_packet(&CCenterChunk {
            chunk_x: new_chunk_center.x.into(),
            chunk_z: new_chunk_center.y.into(),
        });
    }
    let level = &world.level;

    let is_spectator = player.is_spectator();
    let spectators_generate_chunks = world
        .level_info
        .load()
        .game_rules
        .spectators_generate_chunks;

    let new_view_level = (!is_spectator || spectators_generate_chunks).then(|| {
        pumpkin_world::chunk_system::ChunkLoading::get_level_from_view_distance(
            u8::from(view_distance) + 1,
        )
    });

    let new_sim_level = (!is_spectator || spectators_generate_chunks).then(|| {
        let sim_dist = world.server.upgrade().map_or(16, |s| {
            s.advanced_config.networking.java.simulation_distance.get()
        });
        pumpkin_world::chunk_system::ChunkLoading::get_level_from_simulation_distance(sim_dist)
    });

    {
        let mut lock = level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let mut held_tickets = player
            .held_chunk_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if let Some(view) = new_view_level {
            lock.add_ticket(new_chunk_center, view);
        }
        if let Some(sim) = new_sim_level {
            lock.add_ticket(new_chunk_center, sim);
        }

        if let Some((held_center, held_view, held_sim)) =
            held_tickets.replace((new_chunk_center, new_view_level, new_sim_level))
        {
            if let Some(view) = held_view {
                lock.remove_ticket(held_center, view);
            }
            if let Some(sim) = held_sim {
                lock.remove_ticket(held_center, sim);
            }
        }
        lock.send_change();
    };

    let (loading, unloading) = Cylindrical::changed_chunks(old_cylindrical, new_cylindrical);
    let loading_chunks: Vec<_> = loading.collect();
    let unloading_chunks: Vec<_> = unloading.collect();
    for pos in &unloading_chunks {
        sender.unload_chunk(&player.client, *pos);
    }
    for pos in &loading_chunks {
        sender.enqueue_chunk(*pos);
    }
    level.mark_chunks_as_newly_watched(&loading_chunks);
    let chunks_to_clean = level.mark_chunks_as_not_watched(&unloading_chunks);
    player.watched_section.store(new_cylindrical);
    drop(sender);

    schedule_chunk_cleanup(&world, chunks_to_clean);

    if !loading_chunks.is_empty() {
        world.spawn_world_entity_chunks(player.clone(), loading_chunks);
    }
}

pub(crate) fn schedule_chunk_cleanup(world: &Arc<World>, chunks_to_clean: Vec<Vector2<i32>>) {
    if !chunks_to_clean.is_empty()
        && let Some(server) = world.server.upgrade()
    {
        let world = world.clone();
        server.spawn_task(async move {
            clean_unwatched_chunks(&world, chunks_to_clean).await;
        });
    }
}

pub(crate) async fn clean_unwatched_chunks(world: &Arc<World>, mut chunks: Vec<Vector2<i32>>) {
    // If unload already holds all permits, its final save covers these chunks.
    let Ok(_permit) = world.transfers.try_acquire() else {
        return;
    };
    world.retain_active_raid_entity_chunks(&mut chunks);
    if !chunks.is_empty() {
        world.remove_entities_in_chunks(&chunks).await;
        world.level.clean_entity_chunks(&chunks);
    }
}
