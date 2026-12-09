use std::sync::atomic::Ordering;

use pumpkin_data::{
    data_component_impl::UseRemainderImpl, item_stack::ItemStack,
    packet::clientbound::play::COOLDOWN,
};
use pumpkin_protocol::{
    java::client::play::CItemCooldown,
    ser::{NetworkReadExt, NetworkWriteExt},
};
use pumpkin_util::{GameMode, version::JavaMinecraftVersion};

use crate::entity::player::{ItemCooldown, Player};

pub(super) fn placement_cooldown(stack: &ItemStack) -> (&str, Option<i32>) {
    let cooldown = stack.get_use_cooldown();
    let group = cooldown
        .and_then(|cooldown| cooldown.cooldown_group.as_deref())
        .unwrap_or(stack.get_item().registry_key);
    let duration = cooldown
        .filter(|_| stack.get_max_use_time() == 0)
        .map(|cooldown| (cooldown.seconds * 20.0) as i32);
    (group, duration)
}

pub(super) fn publish_placement_cooldown(player: &Player, group: &str, cooldown: ItemCooldown) {
    use JavaMinecraftVersion as V;

    let Some(client) = player.client.java() else {
        return;
    };
    // Historical play IDs: https://github.com/Pumpkin-MC/pumpkin-java-multiversion/blob/949075e53084f491f892d54b023ede2dc0991708/src/legacy/generated_ids.rs#L803-L807
    let packet_id = match client.version.load() {
        V::V_1_21_2 | V::V_1_21_4 => 0x17,
        V::V_1_21_5
        | V::V_1_21_6
        | V::V_1_21_7
        | V::V_1_21_9
        | V::V_1_21_11
        | V::V_26_1
        | V::V_26_2 => 0x16,
        V::V_26_3 => COOLDOWN.0,
        // Earlier clients expect a numeric item ID. The translator only remaps
        // the packet ID and would forward an incompatible string group.
        // The server still enforces the group cooldown for those clients.
        _ => return,
    };
    let group = ItemCooldown::group_key(group);
    let lock_current = || {
        let cooldowns = player
            .item_cooldowns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tick = player.tick_counter.load(Ordering::Relaxed);
        ItemCooldown::find_group(&cooldowns, group, tick)
            .is_some_and(|current| {
                current.start_tick == cooldown.start_tick && current.duration == cooldown.duration
            })
            .then_some(cooldowns)
    };
    let remaining = || {
        cooldown
            .remaining_at(player.tick_counter.load(Ordering::Relaxed))
            .max(0)
    };
    let Some(duration) = lock_current().map(|_guard| remaining()) else {
        return;
    };
    let serialize =
        |ticks: i32| client.serialize_packet(&CItemCooldown::new(group.to_owned(), ticks.into()));
    let Ok(original) = serialize(duration) else {
        return;
    };
    client.try_enqueue_packet_data_projecting(
        original,
        lock_current,
        |data, primary, guard| {
            let mut payload = data.as_ref();
            let same_group = payload.get_var_int().is_ok_and(|id| packet_id == id.0)
                && payload
                    .get_var_int()
                    .ok()
                    .and_then(|length| usize::try_from(length.0).ok())
                    .is_some_and(|length| {
                        let Some((name, rest)) = payload.split_at_checked(length) else {
                            return false;
                        };
                        payload = rest;
                        std::str::from_utf8(name)
                            .is_ok_and(|name| ItemCooldown::group_key(name) == group)
                    });
            if guard.is_none() {
                return (!primary && !same_group).then_some(data);
            }
            if !same_group {
                return Some(data);
            }
            let ticks = remaining();
            let mut old_duration = payload;
            if old_duration.get_var_int().is_ok_and(|old| old.0 == ticks) && old_duration.is_empty()
            {
                return Some(data);
            }
            let mut projected = data[..data.len() - payload.len()].to_vec();
            projected.write_var_int(&ticks.into()).ok()?;
            Some(projected.into())
        },
        |_, _, _| {},
    );
}

pub(super) fn commit_placement_item(
    player: &Player,
    slot_index: usize,
    stack: &ItemStack,
    gamemode: GameMode,
    group: &str,
    duration: Option<i32>,
) -> Option<(ItemStack, Option<ItemCooldown>)> {
    let mut cooldowns = player
        .item_cooldowns
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tick = player.tick_counter.load(Ordering::Relaxed);
    if ItemCooldown::find_group(&cooldowns, group, tick)
        .is_some_and(|cooldown| cooldown.remaining_at(tick) > 0)
    {
        return None;
    }
    let mut consumed = stack.clone();
    consumed.decrement_unless_creative(gamemode, 1);
    if !player
        .inventory
        .replace_slot_if_same(slot_index, stack, consumed.clone())
    {
        return None;
    }
    let cooldown = duration.map(|duration| {
        let cooldown = ItemCooldown {
            start_tick: tick,
            duration,
        };
        ItemCooldown::set_group(&mut cooldowns, ItemCooldown::group_key(group), cooldown);
        cooldown
    });
    Some((consumed, cooldown))
}

pub(super) fn finish_placement_inventory(
    player: &Player,
    slot_index: usize,
    stack: &ItemStack,
    consumed: &ItemStack,
    gamemode: GameMode,
) {
    let (remaining, mut extra) = if stack.get_max_use_time() == 0
        && let Some(remainder) = stack.get_data_component::<UseRemainderImpl>()
    {
        let mut extra = None;
        let remaining = remainder.convert_into_remainder(
            consumed.clone(),
            stack.item_count,
            gamemode == GameMode::Creative,
            |stack| extra = Some(stack),
        );
        (remaining, extra)
    } else {
        (consumed.clone(), None)
    };
    let updated = player
        .inventory
        .replace_slot_if_same(slot_index, consumed, remaining.clone());
    if updated {
        player.sync_hand_slot(slot_index, remaining);
    } else if consumed.is_empty() && !remaining.is_empty() {
        // The placement earned this remainder before a callback refilled the hand.
        extra = Some(remaining);
    }
    if let Some(extra) = extra {
        player.inventory().offer(extra, false, player);
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use bytes::Bytes;
    use pumpkin_protocol::{
        ClientPacket, java::packet_decoder::TCPNetworkDecoder, ser::WritingError,
    };

    use super::*;
    use crate::plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent,
    };
    use crate::server::Server;
    use crate::world::vehicle_tests::{TestResult, java_rider, vehicle_world};

    const GROUP: &str = "oak_boat";
    const COOLDOWN_WIRE_IDS: [(JavaMinecraftVersion, i32); 3] = [
        (JavaMinecraftVersion::V_1_21_4, 0x17),
        (JavaMinecraftVersion::V_1_21_5, 0x16),
        (JavaMinecraftVersion::V_26_3, COOLDOWN.0),
    ];

    struct CooldownReplacement {
        old: Bytes,
        unrelated: Bytes,
    }

    impl EventRwHandler<PacketSentEvent> for CooldownReplacement {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id != COOLDOWN.0 {
                    return;
                }
                let Some(client) = event.player.client.java() else {
                    return;
                };
                let version = client.version.load();
                let Some((_, wire_id)) = COOLDOWN_WIRE_IDS
                    .into_iter()
                    .find(|&(candidate, _)| candidate == version)
                else {
                    return;
                };
                event
                    .player
                    .item_cooldowns
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(
                        "minecraft:oak_boat".to_owned(),
                        ItemCooldown {
                            start_tick: 0,
                            duration: 70,
                        },
                    );
                event.packet_id = wire_id;
                event.payload = self.old.clone();
                event.extra_packets.extend([
                    (wire_id, self.old.clone()),
                    (wire_id, self.unrelated.clone()),
                ]);
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stale_translated_boat_cooldown_drops_only_its_own_frames() -> TestResult {
        let directory = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&directory).await?;
        let (player, peer) = java_rider(&server, &world, "BoatPlacer")?;
        let client = player.client.java().ok_or("Missing Java client")?;
        client.set_player(player.clone());
        let cooldown = ItemCooldown {
            start_tick: 0,
            duration: 20,
        };

        let cooldown_body = |group: &str, ticks: i32| {
            let mut body = Vec::new();
            CItemCooldown::new(group.to_owned(), ticks.into())
                .write_packet_data(&mut body, &JavaMinecraftVersion::V_1_21_4)?;
            Ok::<_, WritingError>(Bytes::from(body))
        };
        let unrelated = cooldown_body("custom:oak_boat", 33)?;
        server.plugin_manager.register_blocking(
            Arc::new(CooldownReplacement {
                old: cooldown_body("minecraft:oak_boat", 20)?,
                unrelated: unrelated.clone(),
            }),
            EventPriority::Normal,
            None,
        );

        let mut decoder = TCPNetworkDecoder::new(peer);
        for (version, wire_id) in COOLDOWN_WIRE_IDS {
            client.version.store(version);
            ItemCooldown::set_group(
                &mut player
                    .item_cooldowns
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                GROUP,
                cooldown,
            );
            publish_placement_cooldown(&player, "minecraft:oak_boat", cooldown);

            let seen = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let packet = decoder.get_raw_packet().await?;
                    if packet.id == wire_id {
                        return Ok::<_, pumpkin_protocol::PacketDecodeError>(packet.payload);
                    }
                }
            })
            .await??;
            assert_eq!(seen, unrelated, "{version:?}");
        }

        client.clear_player();
        world.level.shutdown().await;
        Ok(())
    }
}
