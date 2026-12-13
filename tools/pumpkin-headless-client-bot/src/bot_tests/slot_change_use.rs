use std::{sync::Arc, time::Duration};

use pumpkin_core::server::Server;
use pumpkin_data::{item::Item, item_stack::ItemStack};
use pumpkin_protocol::{
    codec::var_int::VarInt,
    java::server::play::{SSetHeldItem, SUseItem},
};

use crate::bot::{HeadlessBot, MAX_POLL_TICKS};

pub async fn run_slot_change_stops_use_test(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    summary_lines: &mut Vec<String>,
) -> Result<(), String> {
    let player = server
        .get_player_by_name(&bot.name)
        .ok_or("Missing slot change test player")?;
    player.inventory.set_selected_slot(0);
    player
        .inventory
        .set_held_item(ItemStack::new(1, &Item::POTION));
    let using = || {
        player
            .living_entity
            .active_hand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    };

    bot.send_packet(&SUseItem {
        hand: VarInt(0),
        sequence: VarInt(1),
        yaw: 0.0,
        pitch: 0.0,
    })
    .await?;
    for _ in 0..MAX_POLL_TICKS {
        server.tick();
        tokio::time::sleep(Duration::from_millis(5)).await;
        if using() {
            break;
        }
    }
    if !using() {
        return Err("slot_change_use: the potion was not being drunk".into());
    }

    bot.send_packet(&SSetHeldItem { slot: 1 }).await?;
    for _ in 0..MAX_POLL_TICKS {
        server.tick();
        tokio::time::sleep(Duration::from_millis(5)).await;
        if player.inventory.get_selected_slot() == 1 {
            break;
        }
    }
    if player.inventory.get_selected_slot() != 1 {
        return Err("slot_change_use: the selected slot did not change".into());
    }
    if using() {
        return Err("slot_change_use: still using the item after the slot changed".into());
    }

    summary_lines.push("[PASS] bot:slot_change_stops_item_use".to_string());
    Ok(())
}
