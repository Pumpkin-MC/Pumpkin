use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};

use pumpkin_data::{data_component_impl::UseRemainderImpl, item_stack::ItemStack};
use pumpkin_protocol::{
    java::client::play::CItemCooldown,
    ser::{NetworkReadExt, NetworkWriteExt},
};
use pumpkin_util::GameMode;

use crate::entity::player::{ItemCooldown, Player};

pub(super) fn block_use_cooldown(stack: &ItemStack) -> (&str, Option<i32>) {
    let cooldown = stack.get_use_cooldown();
    let group = cooldown
        .and_then(|cooldown| cooldown.cooldown_group.as_deref())
        .unwrap_or(stack.get_item().registry_key);
    (
        group,
        cooldown.map(|cooldown| (cooldown.seconds * 20.0) as i32),
    )
}

/// ItemStack.use defers side effects for a timed use. ItemStack.useOn applies
/// them immediately, including when a cart with consumable data is placed.
pub(super) fn placement_cooldown(stack: &ItemStack) -> (&str, Option<i32>) {
    let (group, duration) = block_use_cooldown(stack);
    let duration = duration.filter(|_| stack.get_base_use_time() <= 0);
    (group, duration)
}

pub fn publish_placement_cooldown(player: &Player, group: &str, cooldown: ItemCooldown) {
    let Some(client) = player.client.java() else {
        return;
    };
    // Numeric cooldown packets from before 1.21.2 cannot carry a group name.
    let Some(packet_id) = CItemCooldown::group_packet_id(client.version.load()) else {
        return;
    };
    let group = ItemCooldown::group_key(group);
    let remaining =
        move |player: &Player, group: &str, cooldowns: &HashMap<String, ItemCooldown>| {
            let tick = player.tick_counter.load(Ordering::Relaxed);
            match ItemCooldown::find_group(cooldowns, group, tick) {
                Some(current)
                    if current.start_tick == cooldown.start_tick
                        && current.duration == cooldown.duration =>
                {
                    Some(current.remaining_at(tick).max(0))
                }
                // Eligibility checks may prune an explicit clear before the writer runs.
                None if cooldown.duration == 0 => Some(0),
                _ => None,
            }
        };
    // Keep competing cooldown updates in enqueue order, even without listeners.
    let cooldowns = player
        .item_cooldowns
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(duration) = remaining(player, group, &cooldowns) else {
        return;
    };
    let packet = CItemCooldown::new(group.to_owned(), duration.into());
    let Ok(original) = client.serialize_packet(&packet) else {
        return;
    };
    let player = client.player.load_full();
    client.try_enqueue_projected(original, move |frames| {
        // A writer-side listener can replace the group or advance the cooldown.
        let Some(player) = player.as_ref() else {
            return;
        };
        let group = packet.group.as_str();
        let cooldowns = player
            .item_cooldowns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ticks = remaining(player, group, &cooldowns);
        drop(cooldowns);
        let keep = |data: &mut bytes::Bytes| {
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
            if !same_group {
                return true;
            }
            let Some(ticks) = ticks else {
                return false;
            };
            let mut old_duration = payload;
            if old_duration.get_var_int().is_ok_and(|old| old.0 == ticks) && old_duration.is_empty()
            {
                return true;
            }
            let mut projected = data[..data.len() - payload.len()].to_vec();
            if projected.write_var_int(&ticks.into()).is_err() {
                return false;
            }
            *data = projected.into();
            true
        };
        if !frames.packet.as_mut().is_some_and(keep) {
            frames.packet = None;
        }
        frames.extras.retain_mut(keep);
    });
}

pub(super) fn commit_placement_item(
    player: &Player,
    slot_index: usize,
    stack: &ItemStack,
    gamemode: GameMode,
    group: &str,
    duration: Option<i32>,
) -> Option<(ItemStack, Option<ItemCooldown>)> {
    commit_item_use(player, group, duration, || {
        debit_vehicle_item(player, slot_index, stack, gamemode)
    })
}

pub(super) fn debit_vehicle_item(
    player: &Player,
    slot_index: usize,
    stack: &ItemStack,
    gamemode: GameMode,
) -> Option<ItemStack> {
    let mut consumed = stack.clone();
    consumed.decrement_unless_creative(gamemode, 1);
    player
        .inventory
        .update_slot_if_same(slot_index, stack, |current| {
            // Departure marks the player before reading these same slots.
            // A later snapshot must see this debit or the placement fails.
            if !placement_session_active(player) {
                return false;
            }
            *current = consumed.clone();
            true
        })
        .then_some(consumed)
}

/// Runs an item debit while its cooldown group is eligible, before publication.
pub(super) fn commit_item_use<T>(
    player: &Player,
    group: &str,
    duration: Option<i32>,
    debit: impl FnOnce() -> Option<T>,
) -> Option<(T, Option<ItemCooldown>)> {
    record_item_use(player, group, duration, debit, true)
}

pub(super) fn complete_item_use<T>(
    player: &Player,
    group: &str,
    duration: Option<i32>,
    debit: impl FnOnce() -> Option<T>,
) -> Option<(T, Option<ItemCooldown>)> {
    record_item_use(player, group, duration, debit, false)
}

fn record_item_use<T>(
    player: &Player,
    group: &str,
    duration: Option<i32>,
    debit: impl FnOnce() -> Option<T>,
    require_eligible: bool,
) -> Option<(T, Option<ItemCooldown>)> {
    let mut cooldowns = player
        .item_cooldowns
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let group = ItemCooldown::group_key(group);
    let tick = player.tick_counter.load(Ordering::Relaxed);
    if require_eligible
        && ItemCooldown::find_group(&cooldowns, group, tick)
            .is_some_and(|cooldown| cooldown.remaining_at(tick) > 0)
    {
        return None;
    }
    let committed = debit()?;
    let cooldown = duration.map(|duration| {
        let cooldown = ItemCooldown {
            start_tick: tick,
            duration,
        };
        ItemCooldown::set_group(&mut cooldowns, group, cooldown);
        cooldown
    });
    Some((committed, cooldown))
}

pub(super) fn placement_session_active(player: &Player) -> bool {
    !player.is_disconnecting()
        && player
            .world()
            .players
            .load()
            .iter()
            .any(|session| std::ptr::eq(session.as_ref(), player))
}

#[derive(Default)]
pub struct PlacementRemainders(Mutex<Vec<Arc<PlacementRemainder>>>);

pub(super) struct PlacementRemainder {
    slot: usize,
    consumed: ItemStack,
    remaining: ItemStack,
    extra: Option<ItemStack>,
}

pub(super) enum PlacementDebit {
    Plain(ItemStack),
    Pending(Arc<PlacementRemainder>),
}

pub(super) fn commit_vehicle_placement(
    player: &Player,
    slot: usize,
    stack: &ItemStack,
    mode: GameMode,
    group: &str,
    duration: Option<i32>,
    apply_remainder: bool,
) -> Option<(PlacementDebit, Option<ItemCooldown>)> {
    commit_with_remainder(player, slot, stack, mode, apply_remainder, || {
        commit_placement_item(player, slot, stack, mode, group, duration)
    })
}

pub(super) fn commit_with_remainder(
    player: &Player,
    slot: usize,
    stack: &ItemStack,
    mode: GameMode,
    apply_remainder: bool,
    debit: impl FnOnce() -> Option<(ItemStack, Option<ItemCooldown>)>,
) -> Option<(PlacementDebit, Option<ItemCooldown>)> {
    // Departure must either reject the debit or see the earned remainder.
    // Ordinary vehicles need no queue entry or additional lock.
    let pending = (apply_remainder
        && mode != GameMode::Creative
        && stack.get_data_component::<UseRemainderImpl>().is_some())
    .then(|| {
        player
            .placement_remainders
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    });
    let (consumed, cooldown) = debit()?;
    let Some(mut pending) = pending else {
        return Some((PlacementDebit::Plain(consumed), cooldown));
    };
    let (remaining, extra) = use_remainder(stack, consumed.clone(), mode);
    let entry = Arc::new(PlacementRemainder {
        slot,
        consumed,
        remaining,
        extra,
    });
    pending.push(entry.clone());
    Some((PlacementDebit::Pending(entry), cooldown))
}

impl PlacementDebit {
    pub(super) fn finish(self, player: &Player, slot: usize) {
        match self {
            Self::Plain(consumed) => {
                if player
                    .inventory
                    .replace_slot_if_same(slot, &consumed, consumed.clone())
                {
                    player.sync_hand_slot(slot, consumed);
                }
            }
            Self::Pending(entry) => player.placement_remainders.settle(player, Some(&entry)),
        }
    }
}

impl PlacementRemainders {
    /// Keep the swap and the displaced items on the same side of the logout
    /// snapshot. Overflow drops must run after releasing the guard.
    pub(super) fn commit_equipment_swap(
        &self,
        player: &Player,
        swap: impl FnOnce() -> Option<(Vec<ItemStack>, Option<ItemCooldown>)>,
    ) -> Option<(Vec<ItemStack>, Option<ItemCooldown>)> {
        let _pending = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !placement_session_active(player) {
            return None;
        }
        let (mut extras, cooldown) = swap()?;
        extras.retain_mut(|extra| {
            player.inventory.insert_stack_anywhere(extra);
            !extra.is_empty()
        });
        Some((extras, cooldown))
    }

    pub(crate) fn settle_on_departure(&self, player: &Player) {
        self.settle(player, None);
    }

    // Normally the statistic callback sees the consumed stack first. Departure
    // inside that callback settles all outstanding uses before saving the player.
    fn settle(&self, player: &Player, target: Option<&Arc<PlacementRemainder>>) {
        loop {
            let mut pending = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(index) = pending
                .iter()
                .position(|entry| target.is_none_or(|t| Arc::ptr_eq(t, entry)))
            else {
                return;
            };
            let entry = pending.remove(index);
            let updated = player.inventory.replace_slot_if_same(
                entry.slot,
                &entry.consumed,
                entry.remaining.clone(),
            );
            let mut extra = if !updated && entry.consumed.is_empty() && !entry.remaining.is_empty()
            {
                Some(entry.remaining.clone())
            } else {
                entry.extra.clone()
            };
            if let Some(stack) = &mut extra {
                player.inventory.insert_stack_anywhere(stack);
            }
            drop(pending);
            // Both packet publication and overflow drops can reenter plugins.
            if updated && target.is_some() {
                player.sync_hand_slot(entry.slot, entry.remaining.clone());
            }
            if let Some(stack) = extra.filter(|stack| !stack.is_empty()) {
                player.drop_item(stack);
            }
            if target.is_some() {
                return;
            }
        }
    }
}

pub(super) fn finish_consumed_inventory(
    player: &Player,
    slot_index: usize,
    stack: &ItemStack,
    consumed: &ItemStack,
    gamemode: GameMode,
) -> bool {
    let (remaining, mut extra) = use_remainder(stack, consumed.clone(), gamemode);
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
    updated
}

pub(super) fn use_remainder(
    stack_before_use: &ItemStack,
    used_stack: ItemStack,
    gamemode: GameMode,
) -> (ItemStack, Option<ItemStack>) {
    let Some(remainder) = stack_before_use.get_data_component::<UseRemainderImpl>() else {
        return (used_stack, None);
    };
    let mut extra = None;
    let remaining = remainder.convert_into_remainder(
        used_stack,
        stack_before_use.item_count,
        gamemode == GameMode::Creative,
        |stack| extra = Some(stack),
    );
    (remaining, extra)
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use bytes::Bytes;
    use pumpkin_data::packet::clientbound::play::COOLDOWN;
    use pumpkin_protocol::{
        ClientPacket, java::packet_decoder::TCPNetworkDecoder, ser::WritingError,
    };
    use pumpkin_util::version::JavaMinecraftVersion;

    use super::*;
    use crate::plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent,
    };
    use crate::server::Server;
    use crate::world::vehicle_tests::{TestResult, java_rider, vehicle_world};

    const GROUP: &str = "oak_boat";
    const COOLDOWN_WIRE_IDS: [(JavaMinecraftVersion, i32); 5] = [
        (JavaMinecraftVersion::V_1_21_4, 0x17),
        (JavaMinecraftVersion::V_1_21_5, 0x16),
        (JavaMinecraftVersion::V_26_3, 0x16),
        (JavaMinecraftVersion::V_26_4, COOLDOWN.0),
        (JavaMinecraftVersion::V_26_4_1, COOLDOWN.0),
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
