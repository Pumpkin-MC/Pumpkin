use std::{
    sync::{Arc, atomic::Ordering::Relaxed},
    time::Duration,
};

use bytes::Buf;
use pumpkin_core::{
    entity::{Entity, EntityBase, decoration::end_crystal::EndCrystalEntity, player::Player},
    server::Server,
    world::{BlockFlags, World},
};
use pumpkin_data::{Block, damage::DamageType, entity::EntityType, packet::CURRENT_MC_VERSION};
use pumpkin_protocol::{
    ServerPacket, VarInt,
    java::client::play::{CEntityVelocity, CExplosion, CKeepAlive},
    packet::MultiVersionJavaPacket,
};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::bot::{HeadlessBot, MAX_POLL_TICKS};

pub async fn run_explosion_knockback_test(
    server: &Arc<Server>,
    bot1: &mut HeadlessBot,
    summary_lines: &mut Vec<String>,
) -> Result<(), String> {
    let player = server
        .get_player_by_name(&bot1.name)
        .ok_or("Missing explosion test player")?;
    let world = player.world();
    let base = BlockPos::new(
        player.position().x.floor() as i32,
        player.position().y.floor() as i32 - 1,
        player.position().z.floor() as i32,
    );
    let center = Vector3::new(
        f64::from(base.0.x) + 0.5,
        f64::from(base.0.y + 1),
        f64::from(base.0.z) + 0.5,
    );

    let mut previous_blocks = Vec::new();
    for x in base.0.x - 2..=base.0.x + 2 {
        for y in base.0.y - 1..=base.0.y + 3 {
            for z in base.0.z - 2..=base.0.z + 2 {
                let pos = BlockPos::new(x, y, z);
                previous_blocks.push((pos, world.get_block_state(&pos).id));
                world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
            }
        }
    }
    world.set_block_state(
        &base,
        Block::OBSIDIAN.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    world.set_block_state(
        &BlockPos::new(base.0.x - 1, base.0.y, base.0.z),
        Block::OBSIDIAN.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );

    let health_states: Vec<_> = server
        .get_all_players()
        .into_iter()
        .map(|other| {
            let max_health = other.living_entity.get_max_health();
            let health = other.living_entity.health.load();
            other.set_max_health(200.0);
            other.set_health(200.0);
            (other, max_health, health)
        })
        .collect();
    let result: Result<(), String> = async {
        // Vanilla gives full exposure with the crystal and the player above the obsidian face.
        for (height, on_ground, expected) in [
            (
                0.0,
                true,
                Vector3::new(-0.48149676911700806, 0.7800247682655086, 0.0),
            ),
            (
                0.25,
                false,
                Vector3::new(-0.4310603003500105, 0.8060827637099752, 0.0),
            ),
        ] {
            let position = center.add_raw(-1.0, height, 0.0);
            bot1.move_to(position, on_ground).await?;
            for _ in 0..MAX_POLL_TICKS {
                server.tick();
                if player.position() == position
                    && player.get_entity().on_ground.load(Relaxed) == on_ground
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            if player.position() != position
                || player.get_entity().on_ground.load(Relaxed) != on_ground
            {
                return Err(format!(
                    "Bot did not reach explosion test position {position:?}"
                ));
            }

            player.living_entity.hurt_cooldown.store(0, Relaxed);
            detonate_crystal(server, bot1, &player, &world, center, expected).await?;
        }
        Ok(())
    }
    .await;

    for (pos, state) in previous_blocks {
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
    }
    for (other, max_health, health) in health_states {
        other.set_max_health(max_health);
        other.set_health(health);
    }
    result?;
    summary_lines.push("[PASS] bot:explosion_player_knockback".into());
    Ok(())
}

async fn detonate_crystal(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    player: &Arc<Player>,
    world: &Arc<World>,
    center: Vector3<f64>,
    expected_knockback: Vector3<f64>,
) -> Result<(), String> {
    const PRE_DETONATION_FENCE: i64 = -2;
    const END_OF_EXPLOSION: i64 = -1;

    let keep_alive_id = CKeepAlive::to_id(CURRENT_MC_VERSION);
    player.get_entity().sync_velocity.store(false, Relaxed);
    player.try_send_client_packet(&CKeepAlive::new(PRE_DETONATION_FENCE));
    loop {
        let packet = bot.next_packet().await?;
        if is_keep_alive_fence(
            packet.id,
            &packet.payload,
            keep_alive_id,
            PRE_DETONATION_FENCE,
        ) {
            break;
        }
    }

    let crystal = Arc::new(EndCrystalEntity::new(Entity::new(
        world.clone(),
        center,
        &EntityType::END_CRYSTAL,
    )));
    if !world.spawn_entity(crystal.clone()) {
        return Err("Could not spawn the End Crystal".into());
    }
    if !crystal.damage_with_context(
        player.as_ref(),
        1.0,
        DamageType::PLAYER_ATTACK,
        None,
        None,
        Some(player.as_ref()),
    ) {
        return Err("Could not detonate the End Crystal".into());
    }

    server.tick();
    player.try_send_client_packet(&CKeepAlive::new(END_OF_EXPLOSION));

    let velocity_id = CEntityVelocity::to_id(CURRENT_MC_VERSION);
    let explosion_id = CExplosion::to_id(CURRENT_MC_VERSION);
    let mut impulse = None;
    loop {
        let packet = bot.next_packet().await?;
        let mut payload = &packet.payload[..];
        if is_keep_alive_fence(packet.id, payload, keep_alive_id, END_OF_EXPLOSION) {
            break;
        }
        if packet.id == explosion_id {
            let (packet_center, knockback) = decode_explosion(payload)?;
            if packet_center == center {
                if impulse.is_some() {
                    return Err("Explosion sent two knockback impulses".into());
                }
                impulse = Some(knockback);
            }
        }
        if packet.id == velocity_id
            && VarInt::decode(&mut payload).is_ok_and(|id| id.0 == player.entity_id())
        {
            return Err("Explosion sent an absolute velocity to the hit player".into());
        }
    }

    let knockback = impulse.ok_or("Missing End Crystal explosion packet")?;
    if (knockback - expected_knockback).length_squared() > 1.0e-12 {
        return Err(format!(
            "Explosion knockback mismatch: expected {expected_knockback:?}, got {knockback:?}"
        ));
    }
    Ok(())
}

fn is_keep_alive_fence(
    packet_id: i32,
    mut payload: &[u8],
    keep_alive_id: i32,
    fence_id: i64,
) -> bool {
    packet_id == keep_alive_id
        && CKeepAlive::read(&mut payload, &CURRENT_MC_VERSION)
            .is_ok_and(|packet| packet.keep_alive_id == fence_id)
}

fn decode_explosion(mut payload: &[u8]) -> Result<(Vector3<f64>, Vector3<f64>), String> {
    if payload.len() < 33 {
        return Err("Explosion packet ended before the knockback flag".into());
    }
    let center = Vector3::new(payload.get_f64(), payload.get_f64(), payload.get_f64());
    let radius = payload.get_f32();
    if radius != 6.0 {
        return Err(format!(
            "Expected an End Crystal explosion, got radius {radius}"
        ));
    }
    let _block_count = payload.get_i32();
    if payload.get_u8() == 0 {
        return Err("Explosion packet had no knockback for the hit player".into());
    }
    if payload.len() < 24 {
        return Err("Explosion packet ended inside the knockback vector".into());
    }
    let knockback = Vector3::new(payload.get_f64(), payload.get_f64(), payload.get_f64());
    if !knockback.x.is_finite() || !knockback.y.is_finite() || !knockback.z.is_finite() {
        return Err("Explosion knockback was not finite".into());
    }

    decode_explosion_tail(payload)?;
    Ok((center, knockback))
}

/// Decodes the rest of the 26.3 `CExplosion` payload, so a truncated packet fails instead of passing.
fn decode_explosion_tail(mut payload: &[u8]) -> Result<(), String> {
    use pumpkin_protocol::{IdOr, SoundEvent, ser::NetworkReadExt};

    let particle = payload
        .get_var_int()
        .map_err(|_| "Explosion packet ended before the particle")?;
    if particle.0 != pumpkin_data::particle::Particle::ExplosionEmitter as i32 {
        return Err(format!("Unexpected explosion particle: {particle:?}"));
    }
    IdOr::<SoundEvent>::read(&mut payload, |read| {
        let sound_name = read.get_str()?.into();
        let range = read.get_option(NetworkReadExt::get_f32)?;
        Ok(SoundEvent { sound_name, range })
    })
    .map_err(|_| "Explosion packet ended inside the sound")?;
    payload
        .get_var_int()
        .map_err(|_| "Explosion packet ended before the block particle pool")?;
    payload
        .get_bool()
        .map_err(|_| "Explosion packet ended before the sound flag")?;
    if !payload.is_empty() {
        return Err("Explosion packet had trailing bytes".into());
    }
    Ok(())
}
