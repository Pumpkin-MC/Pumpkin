use std::sync::Arc;

use pumpkin_core::{command::CommandSender, server::Server};
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_protocol::{
    codec::var_long::VarLong, java::client::play::CSetBorderLerpSize,
    packet::MultiVersionJavaPacket,
};

use crate::bot::HeadlessBot;

pub async fn run_world_border_test(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    summary_lines: &mut Vec<String>,
) -> Result<(), String> {
    let player = server
        .get_player_by_name(&bot.name)
        .ok_or("Missing world border test player")?;
    let world = player.world();
    let from = world
        .worldborder
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .new_diameter;
    let to = from - 1000.0;
    let source = CommandSender::Console.into_source(server);
    server
        .command_dispatcher
        .load()
        .handle_command(&source, &format!("worldborder set {to} 30s"));

    let lerp_id = CSetBorderLerpSize::to_id(CURRENT_MC_VERSION);
    let packet = loop {
        let packet = bot.next_packet().await?;
        if packet.id == lerp_id {
            break packet;
        }
    };
    // Payload: old diameter, new diameter, then the time as a VarLong.
    let ticks = VarLong::decode(
        &mut packet
            .payload
            .get(16..)
            .ok_or("world_border: short lerp packet")?,
    )
    .map_err(|err| format!("world_border: unreadable lerp packet: {err}"))?;
    world
        .worldborder
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .set_diameter(&world, from, None);
    if *ticks != 600 {
        return Err(format!(
            "world_border: a 30 s shrink from {from} to {to} reached the client as {}, expected 600 ticks",
            *ticks
        ));
    }

    summary_lines.push("[PASS] bot:world_border_transition_in_ticks".to_string());
    Ok(())
}
