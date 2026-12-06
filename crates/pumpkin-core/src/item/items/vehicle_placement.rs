use std::sync::atomic::Ordering;

use pumpkin_data::{data_component_impl::UseRemainderImpl, item_stack::ItemStack};
use pumpkin_protocol::{
    java::client::play::CItemCooldown,
    packet::MultiVersionJavaPacket,
    ser::{NetworkReadExt, NetworkWriteExt},
};
use pumpkin_util::GameMode;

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
    let Some(client) = player.client.java() else {
        return;
    };
    let lock_current = || {
        let cooldowns = player
            .item_cooldowns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cooldowns
            .get(group)
            .is_some_and(|current| {
                current.start_tick == cooldown.start_tick && current.duration == cooldown.duration
            })
            .then_some(cooldowns)
    };
    let remaining = || {
        let elapsed = player
            .tick_counter
            .load(Ordering::Relaxed)
            .saturating_sub(cooldown.start_tick);
        cooldown.duration.saturating_sub(elapsed).max(0)
    };
    let Some(duration) = lock_current().map(|_guard| remaining()) else {
        return;
    };
    let serialize =
        |ticks: i32| client.serialize_packet(&CItemCooldown::new(group.to_owned(), ticks.into()));
    let Ok(original) = serialize(duration) else {
        return;
    };
    let packet_id = CItemCooldown::to_id(pumpkin_data::packet::CURRENT_MC_VERSION);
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
                        std::str::from_utf8(name).is_ok_and(|name| name == group)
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
    if cooldowns
        .get(group)
        .is_some_and(|cooldown| tick.saturating_sub(cooldown.start_tick) < cooldown.duration)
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
        cooldowns.insert(group.to_owned(), cooldown);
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
