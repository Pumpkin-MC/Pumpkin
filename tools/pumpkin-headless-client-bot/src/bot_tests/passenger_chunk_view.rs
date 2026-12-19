use std::{sync::Arc, time::Duration};

use pumpkin_core::{
    entity::{
        EntityBase, position_riders,
        vehicle::minecart::{AbstractMinecart, MinecartType},
    },
    server::Server,
};
use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
use pumpkin_protocol::{
    ServerPacket,
    java::{
        client::play::CPlayerPosition,
        server::play::{SConfirmTeleport, SPlayerRotation},
    },
    packet::MultiVersionJavaPacket,
};
use pumpkin_util::math::vector3::Vector3;

use crate::bot::{HeadlessBot, MAX_POLL_TICKS};

const BOT_NAME: &str = "PassengerBot";

/// A passenger of a server-driven vehicle only sends rotation packets, and each one must still
/// move its chunk view with the vehicle.
pub async fn run_passenger_chunk_view_test(
    server: &Arc<Server>,
    addr: std::net::SocketAddr,
    summary_lines: &mut Vec<String>,
) -> Result<(), String> {
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut bot = HeadlessBot::connect_and_join(addr, BOT_NAME).await?;

    let mut player = None;
    for _ in 0..MAX_POLL_TICKS {
        server.tick().await.map_err(|error| error.to_string())?;
        tokio::time::sleep(Duration::from_millis(5)).await;
        player = world.get_player_by_name(BOT_NAME);
        if player.is_some() {
            break;
        }
    }
    let Some(player) = player else {
        return Err(format!("Could not find '{BOT_NAME}' in the overworld"));
    };

    let from = player.get_entity().pos.load();
    let minecart = Arc::new(AbstractMinecart::new(
        world.clone(),
        from,
        MinecartType::Rideable,
    ));
    if !world.spawn_entity(minecart.clone()) {
        return Err("Could not spawn the minecart".to_string());
    }
    let vehicle: Arc<dyn EntityBase> = minecart;
    vehicle
        .get_entity()
        .add_passenger(vehicle.clone(), player.clone());
    if !player.get_entity().has_vehicle() {
        return Err("The bot did not mount the minecart".to_string());
    }

    // Mounting teleports the rider to the seat; a real client confirms it before moving on.
    let position_id = CPlayerPosition::to_id(CURRENT_MC_VERSION);
    loop {
        let packet = bot.next_packet().await?;
        if packet.id != position_id {
            continue;
        }
        let mut payload = &packet.payload[..];
        let seat = CPlayerPosition::read(&mut payload, &CURRENT_MC_VERSION)
            .map_err(|err| format!("Failed to read CPlayerPosition: {err}"))?;
        bot.send_packet(&SConfirmTeleport {
            teleport_id: seat.teleport_id,
            position: seat.position,
            yaw: seat.yaw,
            pitch: seat.pitch,
        })
        .await?;
        break;
    }
    for _ in 0..10 {
        server.tick().await.map_err(|error| error.to_string())?;
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // The server moves the minecart 8 blocks a tick; the bot only reports its rotation.
    let start = player.get_entity().chunk_pos.load();
    for step in 1..=20 {
        vehicle
            .get_entity()
            .set_pos(Vector3::new(from.x + 8.0 * f64::from(step), from.y, from.z));
        position_riders(vehicle.as_ref());
        bot.send_packet(&SPlayerRotation {
            yaw: 0.0,
            pitch: 0.0,
            ground: false,
            horizontal_collision: false,
        })
        .await?;
        server.tick().await.map_err(|error| error.to_string())?;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // Poll until the last rotation packets have reached the server.
    let expected = player.get_entity().chunk_pos.load();
    if expected == start {
        return Err("The passenger never left its starting chunk".to_string());
    }
    let mut watched = player.watched_section.load().center;
    for _ in 0..MAX_POLL_TICKS {
        server.tick().await.map_err(|error| error.to_string())?;
        tokio::time::sleep(Duration::from_millis(5)).await;
        watched = player.watched_section.load().center;
        if watched == expected {
            break;
        }
    }
    if watched != expected {
        return Err(format!(
            "Passenger chunk view stayed at {watched:?}, expected {expected:?}"
        ));
    }

    summary_lines.push("[PASS] bot:passenger_chunk_view_follows_vehicle".to_string());
    Ok(())
}
