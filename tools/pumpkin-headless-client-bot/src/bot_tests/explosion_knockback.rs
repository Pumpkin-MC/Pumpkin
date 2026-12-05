use std::{
    collections::HashSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize},
    },
};

use bytes::Buf;
use pumpkin_core::{
    block::entities::block_entity_from_nbt,
    entity::{Entity, EntityBase, decoration::end_crystal::EndCrystalEntity, player::Player},
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        api::events::{
            block::block_explode::BlockExplodeEvent,
            entity::{entity_damage::EntityDamageEvent, entity_knockback::EntityKnockbackEvent},
            player::player_velocity::PlayerVelocityEvent,
            server::packet::PacketSentEvent,
        },
    },
    server::Server,
    world::{BlockFlags, ExplosionInteraction, World},
};
use pumpkin_data::{
    Block, attributes::Attributes, damage::DamageType, entity::EntityType,
    packet::CURRENT_MC_VERSION,
};
use pumpkin_protocol::{
    ServerPacket,
    codec::{lp_vector_3d::LpVector3d, var_int::VarInt},
    java::{
        client::play::{CEntityVelocity, CExplosion, CPlayerPosition},
        server::play::SConfirmTeleport,
    },
    packet::MultiVersionJavaPacket,
};
use pumpkin_util::gamemode::GameMode;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::bot::HeadlessBot;

const STANDING_KNOCKBACK: Vector3<f64> =
    Vector3::new(-0.48149676911700806, 0.7800247682655086, 0.0);
const MOTION_BARRIER: Vector3<f64> = Vector3::new(7.125, -3.75, 2.625);
const MOTION_BARRIER_TOLERANCE: f64 = 0.001;

type DecodedExplosionPacket = (Vector3<f64>, f32, Option<Vector3<f64>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AbsoluteMotionTiming {
    EntityKnockback,
    BlockExplode,
    PlayerVelocity,
}

#[derive(Debug)]
enum OwnMotionOrExplosion {
    Motion(Vector3<f64>),
    Explosion(DecodedExplosionPacket),
}

struct ZeroVelocityOnBlockExplode {
    calls: Arc<AtomicUsize>,
    enabled: Arc<AtomicBool>,
}

struct ZeroVelocityOnEntityKnockback {
    calls: Arc<AtomicUsize>,
    enabled: Arc<AtomicBool>,
    player_id: i32,
}

struct ApplyKnockbackFromEntityEvent {
    player_id: i32,
    applied: Arc<AtomicBool>,
    accepted_velocity: Arc<Mutex<Option<Vector3<f64>>>>,
}

#[derive(Clone, Copy)]
enum VelocityAction {
    Allow,
    Zero,
    OverrideAbsolute,
    ApplyKnockbackAndCancel,
    Cancel,
}

struct CancelBlockExplode {
    enabled: Arc<AtomicBool>,
}

impl EventRwHandler<BlockExplodeEvent> for CancelBlockExplode {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut BlockExplodeEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.enabled.load(std::sync::atomic::Ordering::SeqCst) {
                event.cancelled = true;
            }
        })
    }
}

struct ScriptedPlayerVelocity {
    actions: &'static [VelocityAction],
    calls: Arc<AtomicUsize>,
    enabled: Arc<AtomicBool>,
    player_id: i32,
    nested_velocity: Option<Arc<Mutex<Option<Vector3<f64>>>>>,
}

struct ZeroVelocityOnPacketSent {
    calls: Arc<AtomicUsize>,
    enabled: Arc<AtomicBool>,
    player_id: i32,
    center: Vector3<f64>,
}

struct ZeroVelocityOnEntityMotionPacket {
    calls: Arc<AtomicUsize>,
    enabled: Arc<AtomicBool>,
    player_id: i32,
}

struct CancelExplosionAndQueueMotion {
    calls: Arc<AtomicUsize>,
    enabled: Arc<AtomicBool>,
    player_id: i32,
    center: Vector3<f64>,
}

struct EqualMotionOnPacketSent {
    calls: Arc<AtomicUsize>,
    enabled: Arc<AtomicBool>,
    player_id: i32,
    center: Vector3<f64>,
    velocity: Vector3<f64>,
}

struct NestedExplosionAfterMotionOnPacketSent {
    calls: Arc<AtomicUsize>,
    enabled: Arc<AtomicBool>,
    player_id: i32,
    outer_center: Vector3<f64>,
    nested_center: Vector3<f64>,
    velocity: Vector3<f64>,
}

struct NestedExplosionOnPacketSent {
    calls: Arc<AtomicUsize>,
    enabled: Arc<AtomicBool>,
    player_id: i32,
    outer_center: Vector3<f64>,
    nested_center: Vector3<f64>,
}

struct NestedExplosionDuringCorrectionOnPacketSent {
    calls: Arc<AtomicUsize>,
    enabled: Arc<AtomicBool>,
    phase: Arc<AtomicUsize>,
    player_id: i32,
    outer_center: Vector3<f64>,
    nested_center: Vector3<f64>,
    velocity: Vector3<f64>,
}

struct MovePlayerOutOfExplosionRangeOnPacketSent {
    calls: Arc<AtomicUsize>,
    player_id: i32,
    explosion_center: Vector3<f64>,
    destination: Vector3<f64>,
}

struct TeleportOnEntityDamage {
    player_id: i32,
    destination: Vector3<f64>,
    calls: Arc<AtomicUsize>,
    enabled: Arc<AtomicBool>,
}

impl EventRwHandler<EntityDamageEvent> for TeleportOnEntityDamage {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut EntityDamageEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_id != self.player_id
                || !self.enabled.load(std::sync::atomic::Ordering::SeqCst)
            {
                return;
            }
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            for world in server.worlds.load().iter() {
                if let Some(player) = world.get_player_by_id(self.player_id) {
                    player.teleport(self.destination, None, None, world.clone());
                    break;
                }
            }
        })
    }
}

fn zero_velocity(server: &Arc<Server>, calls: &AtomicUsize, enabled: &AtomicBool) {
    if !enabled.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if let Some(player) = server.get_player_by_name("TestBot2") {
        player.set_velocity(Vector3::default());
    }
}

impl EventRwHandler<BlockExplodeEvent> for ZeroVelocityOnBlockExplode {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _event: &'a mut BlockExplodeEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move { zero_velocity(server, &self.calls, &self.enabled) })
    }
}

impl EventRwHandler<EntityKnockbackEvent> for ZeroVelocityOnEntityKnockback {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut EntityKnockbackEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_id == self.player_id {
                zero_velocity(server, &self.calls, &self.enabled);
            }
        })
    }
}

impl EventRwHandler<EntityKnockbackEvent> for ApplyKnockbackFromEntityEvent {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut EntityKnockbackEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_id == self.player_id
                && !self.applied.swap(true, std::sync::atomic::Ordering::SeqCst)
                && let Some(player) = server.get_player_by_name("TestBot2")
            {
                player.apply_knockback(0.5, 1.0, 0.0);
                *self
                    .accepted_velocity
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some(player.get_entity().velocity.load());
            }
        })
    }
}

impl EventRwHandler<PacketSentEvent> for ZeroVelocityOnPacketSent {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.player.entity_id() == self.player_id
                && event.packet_id == CExplosion::to_id(CURRENT_MC_VERSION)
                && self.enabled.load(std::sync::atomic::Ordering::SeqCst)
            {
                let mut payload = &event.payload[..];
                if payload.len() >= 24 {
                    let packet_center =
                        Vector3::new(payload.get_f64(), payload.get_f64(), payload.get_f64());
                    if packet_center == self.center
                        && self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
                    {
                        event.player.set_velocity(Vector3::default());
                    }
                }
            }
        })
    }
}

impl EventRwHandler<PacketSentEvent> for ZeroVelocityOnEntityMotionPacket {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.player.entity_id() == self.player_id
                && event.packet_id == CEntityVelocity::to_id(CURRENT_MC_VERSION)
                && self.enabled.load(std::sync::atomic::Ordering::SeqCst)
                && self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
            {
                event.player.set_velocity(Vector3::default());
            }
        })
    }
}

impl EventRwHandler<PacketSentEvent> for CancelExplosionAndQueueMotion {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.player.entity_id() == self.player_id
                && event.packet_id == CExplosion::to_id(CURRENT_MC_VERSION)
                && self.enabled.load(std::sync::atomic::Ordering::SeqCst)
            {
                let mut payload = &event.payload[..];
                if payload.len() >= 24 {
                    let packet_center =
                        Vector3::new(payload.get_f64(), payload.get_f64(), payload.get_f64());
                    if packet_center == self.center
                        && self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
                    {
                        event.player.set_velocity(Vector3::default());
                        event.cancelled = true;
                    }
                }
            }
        })
    }
}

impl EventRwHandler<PacketSentEvent> for EqualMotionOnPacketSent {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.player.entity_id() == self.player_id
                && event.packet_id == CExplosion::to_id(CURRENT_MC_VERSION)
                && self.enabled.load(std::sync::atomic::Ordering::SeqCst)
            {
                let mut payload = &event.payload[..];
                if payload.len() >= 24 {
                    let packet_center =
                        Vector3::new(payload.get_f64(), payload.get_f64(), payload.get_f64());
                    if packet_center == self.center
                        && self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
                    {
                        event.player.send_own_velocity(self.velocity);
                    }
                }
            }
        })
    }
}

impl EventRwHandler<PacketSentEvent> for NestedExplosionAfterMotionOnPacketSent {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.player.entity_id() != self.player_id
                || event.packet_id != CExplosion::to_id(CURRENT_MC_VERSION)
                || !self.enabled.load(std::sync::atomic::Ordering::SeqCst)
            {
                return;
            }
            let mut payload = &event.payload[..];
            if payload.len() < 24 {
                return;
            }
            let packet_center =
                Vector3::new(payload.get_f64(), payload.get_f64(), payload.get_f64());
            if packet_center == self.outer_center
                && self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
            {
                event.player.send_own_velocity(self.velocity);
                event
                    .player
                    .world()
                    .explode(self.nested_center, 6.0, ExplosionInteraction::None);
            }
        })
    }
}

impl EventRwHandler<PacketSentEvent> for NestedExplosionOnPacketSent {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.player.entity_id() != self.player_id
                || event.packet_id != CExplosion::to_id(CURRENT_MC_VERSION)
                || !self.enabled.load(std::sync::atomic::Ordering::SeqCst)
            {
                return;
            }
            let mut payload = &event.payload[..];
            if payload.len() < 24 {
                return;
            }
            let packet_center =
                Vector3::new(payload.get_f64(), payload.get_f64(), payload.get_f64());
            if packet_center == self.outer_center
                && self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
            {
                event
                    .player
                    .world()
                    .explode(self.nested_center, 6.0, ExplosionInteraction::None);
            }
        })
    }
}

impl EventRwHandler<PacketSentEvent> for NestedExplosionDuringCorrectionOnPacketSent {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.player.entity_id() != self.player_id
                || !self.enabled.load(std::sync::atomic::Ordering::SeqCst)
            {
                return;
            }
            if event.packet_id == CExplosion::to_id(CURRENT_MC_VERSION) {
                let mut payload = &event.payload[..];
                if payload.len() < 24 {
                    return;
                }
                let packet_center =
                    Vector3::new(payload.get_f64(), payload.get_f64(), payload.get_f64());
                if packet_center == self.outer_center
                    && self.phase.swap(1, std::sync::atomic::Ordering::SeqCst) == 0
                {
                    self.phase.store(2, std::sync::atomic::Ordering::SeqCst);
                    event.player.send_own_velocity(self.velocity);
                }
            } else if event.packet_id == CEntityVelocity::to_id(CURRENT_MC_VERSION)
                && self.phase.swap(3, std::sync::atomic::Ordering::SeqCst) == 2
            {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                event
                    .player
                    .world()
                    .explode(self.nested_center, 6.0, ExplosionInteraction::None);
            }
        })
    }
}

impl EventRwHandler<PacketSentEvent> for MovePlayerOutOfExplosionRangeOnPacketSent {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.player.entity_id() != self.player_id
                || event.packet_id != CExplosion::to_id(CURRENT_MC_VERSION)
            {
                return;
            }
            let mut payload = &event.payload[..];
            if payload.len() < 24 {
                return;
            }
            let packet_center =
                Vector3::new(payload.get_f64(), payload.get_f64(), payload.get_f64());
            if packet_center == self.explosion_center
                && self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
            {
                event
                    .player
                    .teleport(self.destination, None, None, event.player.world());
            }
        })
    }
}

impl EventRwHandler<PlayerVelocityEvent> for ScriptedPlayerVelocity {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerVelocityEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.player.entity_id() != self.player_id
                || !self.enabled.load(std::sync::atomic::Ordering::SeqCst)
            {
                return;
            }
            let action = self
                .actions
                .get(self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst))
                .copied()
                .unwrap_or(VelocityAction::Allow);
            match action {
                VelocityAction::Allow => {}
                VelocityAction::Zero => event.player.set_velocity(Vector3::default()),
                VelocityAction::OverrideAbsolute => event.velocity = MOTION_BARRIER,
                VelocityAction::ApplyKnockbackAndCancel => {
                    event.player.apply_knockback(0.5, 1.0, 0.0);
                    if let Some(nested_velocity) = &self.nested_velocity {
                        *nested_velocity
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some(event.player.get_entity().velocity.load());
                    }
                    event.cancelled = true;
                }
                VelocityAction::Cancel => event.cancelled = true,
            }
        })
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "the end-to-end scenario keeps setup, execution, and restoration together"
)]
pub async fn run_explosion_knockback_test(
    server: &Arc<Server>,
    bot1: &mut HeadlessBot,
    bot2: &mut HeadlessBot,
    summary_lines: &mut Vec<String>,
) -> Result<(), String> {
    let player = server
        .get_player_by_name("TestBot1")
        .ok_or("Missing TestBot1")?;
    let bot2_player = server
        .get_player_by_name("TestBot2")
        .ok_or("Missing TestBot2")?;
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

    // Explosion knockback is under test; destructive block changes are not.
    let cancel_block_explode = Arc::new(AtomicBool::new(true));
    server.plugin_manager.register_blocking(
        Arc::new(CancelBlockExplode {
            enabled: cancel_block_explode.clone(),
        }),
        EventPriority::Highest,
        None,
    );

    let mut changed_blocks = HashSet::new();
    for x in base.0.x - 2..=base.0.x + 2 {
        for y in base.0.y - 1..=base.0.y + 3 {
            for z in base.0.z - 2..=base.0.z + 2 {
                changed_blocks.insert(BlockPos::new(x, y, z));
            }
        }
    }
    // Keep the distant exposure ray deterministic in every generated world.
    for x in base.0.x + 1..=base.0.x + 65 {
        for y in base.0.y + 20..=base.0.y + 23 {
            for z in base.0.z - 1..=base.0.z + 1 {
                changed_blocks.insert(BlockPos::new(x, y, z));
            }
        }
    }
    let previous_blocks: Vec<_> = changed_blocks
        .into_iter()
        .map(|pos| {
            let state = world.get_block_state(&pos).id;
            let block_entity_nbt = world.get_block_entity_nbt(&pos);
            world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
            (pos, state, block_entity_nbt)
        })
        .collect();
    world.set_block_state(
        &base,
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
    let bot1_original_position = bot1.position;
    let bot1_original_on_ground = player
        .get_entity()
        .on_ground
        .load(std::sync::atomic::Ordering::Relaxed);
    let bot2_original_position = bot2.position;
    let bot2_original_on_ground = bot2_player
        .get_entity()
        .on_ground
        .load(std::sync::atomic::Ordering::Relaxed);
    let result: Result<(), String> = async {
        let standing = center.add_raw(-1.0, 0.0, 0.0);
        teleport_bot_to(server, bot1, &player, standing, true).await?;
        // Expected from vanilla geometry: one block horizontally away and eye height 1.62.
        detonate_crystal(server, bot1, &player, &world, center, STANDING_KNOCKBACK).await?;

        let jumping = center.add_raw(-1.0, 0.25, 0.0);
        teleport_bot_to(server, bot1, &player, jumping, false).await?;
        detonate_crystal(
            server,
            bot1,
            &player,
            &world,
            center,
            Vector3::new(-0.43106030120475536, 0.8060827632528925, 0.0),
        )
        .await?;

        check_distant_explosion_knockback(server, bot1, bot2, &world, center).await
    }
    .await;
    cancel_block_explode.store(false, std::sync::atomic::Ordering::SeqCst);

    for (other, max_health, health) in health_states {
        other.set_max_health(max_health);
        other.set_health(health);
    }
    let mut restore_errors = Vec::new();
    if let Err(error) = teleport_bot_to(
        server,
        bot1,
        &player,
        bot1_original_position,
        bot1_original_on_ground,
    )
    .await
    {
        restore_errors.push(format!("bot1 restoration failed: {error}"));
    }
    if let Err(error) = teleport_bot_to(
        server,
        bot2,
        &bot2_player,
        bot2_original_position,
        bot2_original_on_ground,
    )
    .await
    {
        restore_errors.push(format!("bot2 restoration failed: {error}"));
    }
    for (pos, state, block_entity_nbt) in previous_blocks {
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
        if let Some(nbt) = block_entity_nbt {
            let Some(entity) = block_entity_from_nbt(&nbt) else {
                restore_errors.push(format!("Could not restore the block entity at {pos:?}"));
                continue;
            };
            world.remove_block_entity(&pos);
            world.add_block_entity(entity);
            world.add_block_entity_nbt(pos, &nbt);
        }
    }
    let restore_error = (!restore_errors.is_empty()).then(|| restore_errors.join("; "));
    combine_test_results(result, restore_error)?;
    summary_lines.push("[PASS] bot:explosion_player_knockback".into());
    Ok(())
}

fn combine_test_results(
    result: Result<(), String>,
    restore_error: Option<String>,
) -> Result<(), String> {
    match (result, restore_error) {
        (Err(scenario), Some(restore)) => {
            return Err(format!(
                "{scenario}; block restoration also failed: {restore}"
            ));
        }
        (Err(scenario), None) => return Err(scenario),
        (Ok(()), Some(restore)) => return Err(restore),
        (Ok(()), None) => {}
    }
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "the scenario keeps related checks together"
)]
async fn check_distant_explosion_knockback(
    server: &Arc<Server>,
    watcher_bot: &mut HeadlessBot,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = server
        .get_player_by_name("TestBot2")
        .ok_or("Missing TestBot2")?;
    let entity = player.get_entity();
    let player_position = center.add_raw(0.0, 20.0, 0.0);
    teleport_bot_to(server, bot, &player, player_position, false).await?;
    // Consume every earlier packet through a marker that cannot hurt either bot.
    let marker_center = center.add_raw(0.0, 17.0, 0.0);
    world.explode(marker_center, 1.0, ExplosionInteraction::None);
    loop {
        let (packet_center, radius, knockback) = next_explosion_packet(bot)
            .await
            .map_err(|error| format!("Waiting for the distant-test marker: {error}"))?;
        if packet_center == marker_center {
            if radius != 1.0 || knockback.is_some() {
                return Err("Invalid explosion packet marker".into());
            }
            break;
        }
    }
    drain_pending_motion(bot, &player).await?;

    entity.velocity.store(Vector3::default());
    entity.last_sent_velocity.store(Vector3::default());
    entity
        .sync_velocity
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let explosion_center = center.add_raw(65.0, 20.0, 0.0);
    world.explode(explosion_center, 33.0, ExplosionInteraction::None);
    let server_velocity = entity.velocity.load();
    if server_velocity == Vector3::default() {
        return Err(format!(
            "Distant explosion applied no server knockback at {player_position:?} from {explosion_center:?}"
        ));
    }
    let trailing_center = center.add_raw(0.0, 16.0, 0.0);
    world.explode(trailing_center, 1.0, ExplosionInteraction::None);
    let motions = collect_motions_until_explosion(bot, player.entity_id(), trailing_center)
        .await
        .map_err(|error| format!("Waiting for distant explosion motion: {error}"))?;
    let [knockback] = motions.as_slice() else {
        return Err(format!(
            "Distant explosion sent {} motion packets instead of one: {motions:?}",
            motions.len()
        ));
    };
    if *knockback == Vector3::default() {
        return Err("Distant explosion applied no client knockback".into());
    }
    if (*knockback - server_velocity).length_squared()
        > MOTION_BARRIER_TOLERANCE * MOTION_BARRIER_TOLERANCE
    {
        return Err(format!(
            "Distant explosion knockback mismatch: sent {knockback:?}, server velocity {server_velocity:?}; server position {:?}",
            player.position(),
        ));
    }

    check_exact_packet_range_boundary(server, bot, world, center).await?;
    check_commit_time_packet_range_recheck(server, bot, world, center).await?;
    check_creative_flying(server, bot, world, center).await?;

    for timing in [
        AbsoluteMotionTiming::BlockExplode,
        AbsoluteMotionTiming::EntityKnockback,
        AbsoluteMotionTiming::PlayerVelocity,
    ] {
        check_absolute_motion_supersedes_knockback(server, bot, world, center, timing)
            .await
            .map_err(|error| format!("{timing:?} scenario: {error}"))?;
    }

    check_absolute_override_supersedes_impulse(server, bot, world, center)
        .await
        .map_err(|error| format!("Absolute velocity override scenario: {error}"))?;
    check_second_explosion_cancellation(server, bot, world, center)
        .await
        .map_err(|error| format!("Second cancellation scenario: {error}"))?;
    check_nested_cancellation(server, bot, world, center)
        .await
        .map_err(|error| format!("Nested cancellation scenario: {error}"))?;
    check_distant_cancellation(server, bot, world, center)
        .await
        .map_err(|error| format!("Distant cancellation scenario: {error}"))?;
    check_packet_sent_supersession(server, bot, world, center)
        .await
        .map_err(|error| format!("PacketSentEvent scenario: {error}"))?;
    check_self_motion_hook_supersession(server, bot, world, center)
        .await
        .map_err(|error| format!("Self-motion hook scenario: {error}"))?;
    check_cancelled_explosion_with_new_motion(server, bot, world, center)
        .await
        .map_err(|error| format!("Cancelled explosion supersession scenario: {error}"))?;
    check_equal_motion_from_packet_hook(server, bot, world, center)
        .await
        .map_err(|error| format!("Equal PacketSentEvent motion scenario: {error}"))?;
    check_nested_additive_after_packet_hook_motion(server, bot, world, center)
        .await
        .map_err(|error| format!("Nested additive explosion scenario: {error}"))?;
    check_nested_additive_preserves_prediction(server, bot, world, center)
        .await
        .map_err(|error| format!("Nested additive prediction scenario: {error}"))?;
    check_nested_additive_during_correction(server, bot, world, center)
        .await
        .map_err(|error| format!("Nested correction scenario: {error}"))?;
    check_knockback_listener_sync_mark(server, bot, world, center).await?;
    check_independent_hurt_mark_survives_absolute_delivery(server, bot, world, center)
        .await
        .map_err(|error| format!("Independent hurt-mark scenario: {error}"))?;
    check_cancelled_velocity_has_no_delivery(server, watcher_bot, bot, world, center)
        .await
        .map_err(|error| format!("Cancelled velocity scenario: {error}"))?;
    check_damage_teleport_preserves_knockback_direction(server, bot, world, center)
        .await
        .map_err(|error| format!("Damage teleport scenario: {error}"))?;

    Ok(())
}

async fn check_damage_teleport_preserves_knockback_direction(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let enabled = Arc::new(AtomicBool::new(true));
    let destination = center.add_raw(1.0, 0.0, 0.0);
    server.plugin_manager.register_blocking(
        Arc::new(TeleportOnEntityDamage {
            player_id: player.entity_id(),
            destination,
            calls: calls.clone(),
            enabled: enabled.clone(),
        }),
        EventPriority::Normal,
        None,
    );

    world.explode(center, 6.0, ExplosionInteraction::None);
    enabled.store(false, std::sync::atomic::Ordering::SeqCst);
    let (packet_center, _, impulse) = next_explosion_packet(bot)
        .await
        .map_err(|error| format!("Waiting for the damage-teleport explosion: {error}"))?;
    if packet_center != center {
        return Err(format!(
            "Damage-teleport explosion had the wrong center: {packet_center:?}"
        ));
    }
    let impulse = impulse.ok_or("Damage-teleport explosion had no knockback impulse")?;
    if impulse.x >= 0.0 {
        return Err(format!(
            "Damage teleport changed the explosion direction: {impulse:?}"
        ));
    }
    if calls.load(std::sync::atomic::Ordering::SeqCst) != 1 {
        return Err(format!(
            "The damage-teleport handler ran {} times instead of once",
            calls.load(std::sync::atomic::Ordering::SeqCst)
        ));
    }
    Ok(())
}

async fn check_commit_time_packet_range_recheck(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let destination = center.add_raw(65.0, 0.0, 0.0);
    server.plugin_manager.register_blocking(
        Arc::new(MovePlayerOutOfExplosionRangeOnPacketSent {
            calls: calls.clone(),
            player_id: player.entity_id(),
            explosion_center: center,
            destination,
        }),
        EventPriority::Normal,
        None,
    );

    world.explode(center, 6.0, ExplosionInteraction::None);
    player.teleport(center.add_raw(-1.0, 0.0, 0.0), None, None, world.clone());

    let marker_center = center.add_raw(0.0, 24.0, 0.0);
    world.explode(marker_center, 1.0, ExplosionInteraction::None);
    let events = collect_events_until_marker(
        bot,
        player.entity_id(),
        marker_center,
        2,
        "commit-time packet range recheck",
    )
    .await?;
    let [
        OwnMotionOrExplosion::Motion(motion),
        OwnMotionOrExplosion::Explosion(marker),
    ] = events.as_slice()
    else {
        return Err(format!(
            "Commit-time packet range recheck had an unexpected event order: {events:?}"
        ));
    };
    if motion == &Vector3::default() {
        return Err(format!(
            "Commit-time packet range recheck did not deliver the accepted motion: {events:?}"
        ));
    }
    if marker.0 != marker_center {
        return Err(format!(
            "Commit-time packet range recheck had the wrong marker: {events:?}"
        ));
    }
    if calls.load(std::sync::atomic::Ordering::SeqCst) != 1 {
        return Err(format!(
            "The commit-time packet range recheck hook ran {} times instead of once",
            calls.load(std::sync::atomic::Ordering::SeqCst)
        ));
    }
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "the end-to-end scenario keeps setup, assertions, and restoration together"
)]
async fn check_cancelled_velocity_has_no_delivery(
    server: &Arc<Server>,
    watcher_bot: &mut HeadlessBot,
    affected_bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let watcher = server
        .get_player_by_name("TestBot1")
        .ok_or("Missing TestBot1 watcher")?;
    let watcher_original_position = watcher.position();
    let watcher_original_on_ground = watcher
        .get_entity()
        .on_ground
        .load(std::sync::atomic::Ordering::Relaxed);
    let affected = server
        .get_player_by_name("TestBot2")
        .ok_or("Missing TestBot2 affected player")?;
    let affected_original_position = affected.position();
    let affected_original_on_ground = affected
        .get_entity()
        .on_ground
        .load(std::sync::atomic::Ordering::Relaxed);
    let result = async {
        let watcher_position = center.add_raw(20.0, 0.0, 0.0);
        teleport_bot_to(server, watcher_bot, &watcher, watcher_position, false).await?;

        let affected = prepare_absolute_motion_scenario(
            server,
            affected_bot,
            world,
            center,
            center.add_raw(-1.0, 0.0, 0.0),
            true,
        )
        .await?;

        // The first setup marker was consumed only by the affected bot. Use a second
        // marker to put both packet streams at a known boundary.
        let boundary_marker = center.add_raw(0.0, 18.0, 0.0);
        world.explode(boundary_marker, 1.0, ExplosionInteraction::None);
        for bot in [&mut *watcher_bot, &mut *affected_bot] {
            loop {
                let (packet_center, _, _) = next_explosion_packet(bot)
                    .await
                    .map_err(|error| {
                        format!("Waiting for the cancellation setup marker: {error}")
                    })?;
                if packet_center == boundary_marker {
                    break;
                }
            }
        }

        let entity = affected.get_entity();
        let retained_velocity = MOTION_BARRIER;
        entity.velocity.store(retained_velocity);
        entity.last_sent_velocity.store(Vector3::default());
        entity
            .velocity_dirty
            .store(false, std::sync::atomic::Ordering::SeqCst);
        entity
            .sync_velocity
            .store(false, std::sync::atomic::Ordering::SeqCst);

        let tracked = world
            .entity_tracker
            .get_tracked_entity(affected.entity_id())
            .ok_or("The affected player is not tracked")?;
        if !tracked.is_seen_by(&watcher.gameprofile.id) {
            return Err("The watcher does not track the affected player".into());
        }

        let (calls, enabled) =
            register_velocity_script(server, &affected, &[VelocityAction::Cancel]);
        world.explode(center, 6.0, ExplosionInteraction::None);
        enabled.store(false, std::sync::atomic::Ordering::SeqCst);

        if calls.load(std::sync::atomic::Ordering::SeqCst) != 1 {
            return Err("The PlayerVelocityEvent was not cancelled exactly once".into());
        }
        if entity.velocity.load() != retained_velocity {
            return Err(format!(
                "The cancelled explosion changed the retained velocity: expected {retained_velocity:?}, got {:?}",
                entity.velocity.load()
            ));
        }

        server.tick();
        let final_marker = center.add_raw(0.0, 19.0, 0.0);
        world.explode(final_marker, 1.0, ExplosionInteraction::None);

        check_cancelled_motion_stream(
            affected_bot,
            affected.entity_id(),
            center,
            final_marker,
            "affected client",
        )
        .await?;
        check_cancelled_motion_stream(
            watcher_bot,
            affected.entity_id(),
            center,
            final_marker,
            "watcher",
        )
        .await?;

        if entity
            .velocity_dirty
            .load(std::sync::atomic::Ordering::SeqCst)
            || entity
                .sync_velocity
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(
                "The cancelled PlayerVelocityEvent left a pending velocity synchronization"
                    .into(),
            );
        }
        Ok(())
    }
    .await;

    let mut restore_errors = Vec::new();
    if let Err(error) = teleport_bot_to(
        server,
        watcher_bot,
        &watcher,
        watcher_original_position,
        watcher_original_on_ground,
    )
    .await
    {
        restore_errors.push(format!("watcher restoration failed: {error}"));
    }
    if let Err(error) = teleport_bot_to(
        server,
        affected_bot,
        &affected,
        affected_original_position,
        affected_original_on_ground,
    )
    .await
    {
        restore_errors.push(format!("affected restoration failed: {error}"));
    }
    let restore_error = (!restore_errors.is_empty()).then(|| restore_errors.join("; "));
    combine_test_results(result, restore_error)
}

async fn check_exact_packet_range_boundary(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player_position = center.add_raw(0.0, 20.0, 0.0);
    let player =
        prepare_absolute_motion_scenario(server, bot, world, center, player_position, false)
            .await?;
    let entity = player.get_entity();
    let explosion_center = player_position.add_raw(64.0, 0.0, 0.0);

    world.explode(explosion_center, 33.0, ExplosionInteraction::None);
    let marker_center = player_position.add_raw(10.0, 0.0, 0.0);
    world.explode(marker_center, 1.0, ExplosionInteraction::None);
    let motions = collect_motions_until_explosion(bot, player.entity_id(), marker_center).await?;
    let [motion] = motions.as_slice() else {
        return Err(format!(
            "The explosion exactly 64 blocks away sent {} motion packets instead of one: {motions:?}",
            motions.len()
        ));
    };
    if *motion == Vector3::default() {
        return Err("The explosion exactly 64 blocks away applied no motion".into());
    }
    if entity.velocity.load() == Vector3::default() {
        return Err("The explosion exactly 64 blocks away left no server velocity".into());
    }
    Ok(())
}

async fn check_creative_flying(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let entity = player.get_entity();
    let previous_gamemode = player.gamemode.load();
    player.set_gamemode(GameMode::Creative);
    player.set_flying(true);

    let result = async {
        world.explode(center, 6.0, ExplosionInteraction::None);
        let (packet_center, radius, knockback) = next_explosion_packet(bot)
            .await
            .map_err(|error| format!("Waiting for creative flying explosion: {error}"))?;
        if packet_center != center || radius != 6.0 {
            return Err(format!(
                "Unexpected creative flying explosion: center {packet_center:?}, radius {radius}"
            ));
        }
        if knockback.is_some() {
            return Err(format!(
                "Creative flying serialized the explosion impulse: {knockback:?}"
            ));
        }
        let motion = next_own_motion(bot, player.entity_id())
            .await
            .map_err(|error| format!("Waiting for creative flying motion: {error}"))?;
        if motion == Vector3::default() {
            return Err("Creative flying received no explosion motion".into());
        }
        if entity.velocity.load() == Vector3::default() {
            return Err("Creative flying received no server velocity".into());
        }

        entity.velocity.store(Vector3::default());
        entity.last_sent_velocity.store(Vector3::default());
        entity
            .sync_velocity
            .store(false, std::sync::atomic::Ordering::SeqCst);
        player
            .living_entity
            .set_attribute_base(&Attributes::EXPLOSION_KNOCKBACK_RESISTANCE, 1.0);
        world.explode(center, 6.0, ExplosionInteraction::None);
        let (packet_center, _, impulse) = next_explosion_packet(bot)
            .await
            .map_err(|error| format!("Waiting for zero-impulse explosion: {error}"))?;
        if packet_center != center || impulse.is_some() {
            return Err(format!(
                "Creative flying zero impulse was serialized incorrectly: center {packet_center:?}, impulse {impulse:?}"
            ));
        }
        let marker_center = center.add_raw(0.0, 18.0, 0.0);
        world.explode(marker_center, 1.0, ExplosionInteraction::None);
        let motions = collect_motions_until_explosion(bot, player.entity_id(), marker_center)
            .await
            .map_err(|error| format!("Waiting for zero-impulse marker: {error}"))?;
        if !motions.is_empty() {
            return Err(format!(
                "Creative flying zero impulse sent replacement motion: {motions:?}"
            ));
        }
        Ok(())
    }
    .await;

    player
        .living_entity
        .set_attribute_base(&Attributes::EXPLOSION_KNOCKBACK_RESISTANCE, 0.0);
    player.set_flying(false);
    player.set_gamemode(previous_gamemode);
    result
}

async fn check_knockback_listener_sync_mark(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let entity = player.get_entity();
    let applied = Arc::new(AtomicBool::new(false));
    let accepted_velocity = Arc::new(Mutex::new(None));
    server.plugin_manager.register_blocking(
        Arc::new(ApplyKnockbackFromEntityEvent {
            player_id: player.entity_id(),
            applied: applied.clone(),
            accepted_velocity: accepted_velocity.clone(),
        }),
        EventPriority::Normal,
        None,
    );

    world.explode(center, 6.0, ExplosionInteraction::None);
    if !applied.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("The knockback listener did not apply its nested impulse".into());
    }
    if !entity
        .sync_velocity
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err("The explosion cleared the listener's hurt velocity mark".into());
    }

    let listener_velocity = accepted_velocity
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .ok_or("Entity knockback listener did not record its impulse")?;
    player.send_velocity_changes();
    let (packet_center, _, explosion_impulse) = next_explosion_packet(bot)
        .await
        .map_err(|error| format!("Waiting for listener explosion: {error}"))?;
    if packet_center != center {
        return Err(format!(
            "Unexpected explosion before listener motion sync: {packet_center:?}"
        ));
    }
    let explosion_impulse =
        explosion_impulse.ok_or("Explosion packet omitted the accepted impulse")?;
    let expected = listener_velocity + explosion_impulse;
    if (entity.velocity.load() - expected).length_squared()
        > MOTION_BARRIER_TOLERANCE * MOTION_BARRIER_TOLERANCE
    {
        return Err(format!(
            "Explosion replaced the nested impulse: expected {expected:?}, got {:?}",
            entity.velocity.load()
        ));
    }
    let sent = next_own_motion(bot, player.entity_id())
        .await
        .map_err(|error| format!("Waiting for listener motion sync: {error}"))?;
    if (sent - expected).length_squared() > MOTION_BARRIER_TOLERANCE * MOTION_BARRIER_TOLERANCE {
        return Err(format!(
            "The listener's absolute motion was not synced: expected {expected:?}, got {sent:?}"
        ));
    }
    Ok(())
}

async fn check_absolute_override_supersedes_impulse(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let entity = player.get_entity();
    let (calls, enabled) =
        register_velocity_script(server, &player, &[VelocityAction::OverrideAbsolute]);
    world.explode(center, 6.0, ExplosionInteraction::None);
    enabled.store(false, std::sync::atomic::Ordering::SeqCst);

    let (packet_center, radius, knockback) = next_explosion_packet(bot)
        .await
        .map_err(|error| format!("Waiting for explosion after velocity override: {error}"))?;
    if packet_center != center || radius != 6.0 {
        return Err(format!(
            "Unexpected explosion after velocity override: center {packet_center:?}, radius {radius}"
        ));
    }
    if knockback.is_some() {
        return Err(format!(
            "The absolute velocity was serialized as an additive impulse: {knockback:?}"
        ));
    }
    let motion = next_own_motion(bot, player.entity_id())
        .await
        .map_err(|error| format!("Waiting for absolute velocity override: {error}"))?;
    if (motion - MOTION_BARRIER).length_squared()
        > MOTION_BARRIER_TOLERANCE * MOTION_BARRIER_TOLERANCE
    {
        return Err(format!(
            "The absolute velocity override was not sent: expected {MOTION_BARRIER:?}, got {motion:?}"
        ));
    }
    if entity.velocity.load() != MOTION_BARRIER
        || calls.load(std::sync::atomic::Ordering::SeqCst) != 1
        || entity
            .sync_velocity
            .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err(format!(
            "Absolute velocity override left inconsistent state: velocity {:?}, calls {}, sync_velocity {}",
            entity.velocity.load(),
            calls.load(std::sync::atomic::Ordering::SeqCst),
            entity
                .sync_velocity
                .load(std::sync::atomic::Ordering::SeqCst),
        ));
    }
    Ok(())
}

async fn check_absolute_motion_supersedes_knockback(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
    timing: AbsoluteMotionTiming,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let entity = player.get_entity();
    let (calls, enabled, interaction) = register_zero_velocity_handler(server, &player, timing);
    world.explode(center, 6.0, interaction);
    enabled.store(false, std::sync::atomic::Ordering::SeqCst);

    let marker_center = center.add_raw(10.0, 0.0, 0.0);
    world.explode(marker_center, 1.0, ExplosionInteraction::None);
    let mut motions = Vec::new();
    let mut explosions = Vec::new();
    loop {
        match next_own_motion_or_explosion(bot, player.entity_id())
            .await
            .map_err(|error| format!("Waiting for events in {timing:?}: {error}"))?
        {
            OwnMotionOrExplosion::Motion(motion) => motions.push(motion),
            OwnMotionOrExplosion::Explosion(packet) => {
                let marker = packet.0 == marker_center;
                explosions.push(packet);
                if marker {
                    break;
                }
            }
        }
    }
    if motions.as_slice() != [Vector3::default()] {
        return Err(format!(
            "The listener sent unexpected absolute motions: {motions:?}"
        ));
    }
    let Some((packet_center, radius, knockback)) =
        explosions.iter().find(|packet| packet.0 == center).copied()
    else {
        return Err("The explosion packet was not collected".into());
    };
    if packet_center != center || radius != 6.0 {
        return Err("Missing the explosion after absolute zero motion".into());
    }
    if knockback.is_some() {
        return Err(format!(
            "Absolute zero motion did not invalidate the recorded knockback: {knockback:?}"
        ));
    }
    let expected_velocity = Vector3::default();
    let expected_calls = if timing == AbsoluteMotionTiming::PlayerVelocity {
        2
    } else {
        1
    };
    if entity.velocity.load() != expected_velocity
        || calls.load(std::sync::atomic::Ordering::SeqCst) != expected_calls
    {
        return Err(format!(
            "Unexpected final velocity or event count: expected {expected_velocity:?}/{expected_calls}, got {:?}/{}",
            entity.velocity.load(),
            calls.load(std::sync::atomic::Ordering::SeqCst),
        ));
    }
    if entity
        .sync_velocity
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err("A superseded explosion left sync_velocity pending".into());
    }
    Ok(())
}

async fn check_second_explosion_cancellation(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let entity = player.get_entity();
    let (calls, enabled) = register_velocity_script(
        server,
        &player,
        &[VelocityAction::Allow, VelocityAction::Cancel],
    );
    world.explode(center, 6.0, ExplosionInteraction::None);
    world.explode(center, 6.0, ExplosionInteraction::None);
    enabled.store(false, std::sync::atomic::Ordering::SeqCst);

    let (_, _, first) = next_explosion_packet(bot).await.map_err(|error| {
        format!("Waiting for first packet in second-cancellation test: {error}")
    })?;
    if first != Some(STANDING_KNOCKBACK) {
        return Err(format!("The first accepted impulse changed: {first:?}"));
    }
    let (_, _, second) = next_explosion_packet(bot).await.map_err(|error| {
        format!("Waiting for second packet in second-cancellation test: {error}")
    })?;
    if second.is_some() {
        return Err(format!("The cancelled explosion had knockback: {second:?}"));
    }
    if entity.velocity.load() != STANDING_KNOCKBACK
        || calls.load(std::sync::atomic::Ordering::SeqCst) != 2
        || entity
            .sync_velocity
            .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err("Cancelling the second explosion discarded the first impulse".into());
    }
    Ok(())
}

async fn check_nested_cancellation(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let entity = player.get_entity();
    let seed_velocity = MOTION_BARRIER;
    entity.velocity.store(seed_velocity);
    let calls = Arc::new(AtomicUsize::new(0));
    let enabled = Arc::new(AtomicBool::new(true));
    let accepted_nested_velocity = Arc::new(Mutex::new(None));
    server.plugin_manager.register_blocking(
        Arc::new(ScriptedPlayerVelocity {
            actions: &[
                VelocityAction::ApplyKnockbackAndCancel,
                VelocityAction::Allow,
            ],
            calls: calls.clone(),
            enabled: enabled.clone(),
            player_id: player.entity_id(),
            nested_velocity: Some(accepted_nested_velocity.clone()),
        }),
        EventPriority::Normal,
        None,
    );
    world.explode(center, 6.0, ExplosionInteraction::None);
    let nested_velocity = accepted_nested_velocity
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .ok_or("The velocity listener did not capture nested knockback")?;
    if nested_velocity == seed_velocity {
        return Err("Nested knockback did not change the seeded velocity".into());
    }

    let (_, _, knockback) = next_explosion_packet(bot)
        .await
        .map_err(|error| format!("Waiting for nested-cancellation explosion: {error}"))?;
    if knockback.is_some() {
        return Err(format!(
            "The cancelled outer event had knockback: {knockback:?}"
        ));
    }
    player.send_velocity_changes();
    enabled.store(false, std::sync::atomic::Ordering::SeqCst);
    let motion = next_own_motion(bot, player.entity_id())
        .await
        .map_err(|error| format!("Waiting for nested-cancellation motion: {error}"))?;
    if (motion - nested_velocity).length_squared()
        > MOTION_BARRIER_TOLERANCE * MOTION_BARRIER_TOLERANCE
    {
        return Err(format!(
            "Nested motion was overwritten: expected {nested_velocity:?}, got {motion:?}"
        ));
    }
    if entity.velocity.load() != nested_velocity
        || calls.load(std::sync::atomic::Ordering::SeqCst) != 2
        || entity
            .sync_velocity
            .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err(format!(
            "Outer cancellation overwrote nested motion: expected {nested_velocity:?}, got {:?}, calls {}, sync_velocity {}",
            entity.velocity.load(),
            calls.load(std::sync::atomic::Ordering::SeqCst),
            entity
                .sync_velocity
                .load(std::sync::atomic::Ordering::SeqCst),
        ));
    }
    Ok(())
}

async fn check_distant_cancellation(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(0.0, 20.0, 0.0),
        false,
    )
    .await
    .map_err(|error| format!("Distant preparation: {error}"))?;
    let entity = player.get_entity();
    let (calls, enabled) = register_velocity_script(
        server,
        &player,
        &[VelocityAction::Allow, VelocityAction::Cancel],
    );
    let explosion_center = center.add_raw(65.0, 20.0, 0.0);
    world.explode(explosion_center, 33.0, ExplosionInteraction::None);
    let accepted_velocity = entity.velocity.load();

    let motion = next_own_motion(bot, player.entity_id())
        .await
        .map_err(|error| format!("First distant motion: {error}"))?;
    if (motion - accepted_velocity).length_squared()
        > MOTION_BARRIER_TOLERANCE * MOTION_BARRIER_TOLERANCE
    {
        return Err(format!(
            "Unexpected first distant motion: sent {motion:?}, accepted {accepted_velocity:?}"
        ));
    }

    world.explode(explosion_center, 33.0, ExplosionInteraction::None);
    enabled.store(false, std::sync::atomic::Ordering::SeqCst);
    let trailing_center = center.add_raw(0.0, 16.0, 0.0);
    world.explode(trailing_center, 1.0, ExplosionInteraction::None);
    match next_own_motion_or_explosion(bot, player.entity_id()).await? {
        OwnMotionOrExplosion::Explosion(packet) if packet.0 == trailing_center => {}
        OwnMotionOrExplosion::Explosion(packet) => {
            return Err(format!(
                "Unexpected explosion packet while waiting for trailing marker: {:?}",
                packet.0
            ));
        }
        OwnMotionOrExplosion::Motion(motion) => {
            return Err(format!(
                "Cancelled distant explosion sent motion: {motion:?}"
            ));
        }
    }
    if entity.velocity.load() != accepted_velocity
        || calls.load(std::sync::atomic::Ordering::SeqCst) != 2
        || entity
            .sync_velocity
            .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err("Distant cancellation did not restore the accepted impulse".into());
    }
    Ok(())
}

async fn check_packet_sent_supersession(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let entity = player.get_entity();
    let calls = Arc::new(AtomicUsize::new(0));
    let enabled = Arc::new(AtomicBool::new(true));
    server.plugin_manager.register_blocking(
        Arc::new(ZeroVelocityOnPacketSent {
            calls: calls.clone(),
            enabled: enabled.clone(),
            player_id: player.entity_id(),
            center,
        }),
        EventPriority::Normal,
        None,
    );
    world.explode(center, 6.0, ExplosionInteraction::None);
    enabled.store(false, std::sync::atomic::Ordering::SeqCst);

    let marker_center = center.add_raw(0.0, 16.0, 0.0);
    world.explode(marker_center, 1.0, ExplosionInteraction::None);
    let events = collect_events_until_marker(
        bot,
        player.entity_id(),
        marker_center,
        3,
        "PacketSentEvent supersession",
    )
    .await?;
    let [
        OwnMotionOrExplosion::Motion(motion),
        OwnMotionOrExplosion::Explosion(explosion),
        OwnMotionOrExplosion::Explosion(marker),
    ] = events.as_slice()
    else {
        return Err(format!(
            "PacketSentEvent supersession had an unexpected event order: {events:?}"
        ));
    };
    if *motion != Vector3::default() {
        return Err(format!(
            "PacketSentEvent did not send nested zero: {motion:?}"
        ));
    }
    let (packet_center, radius, knockback) = *explosion;
    if radius != 6.0 {
        return Err(format!(
            "PacketSentEvent explosion had unexpected radius {radius} at {packet_center:?}"
        ));
    }
    if knockback.is_some() {
        return Err(format!(
            "The superseded explosion still carried an impulse: {knockback:?}; server position {:?}; on_ground {}; server velocity {:?}; listener calls {}; sync_velocity {}",
            player.position(),
            entity.on_ground.load(std::sync::atomic::Ordering::Relaxed),
            entity.velocity.load(),
            calls.load(std::sync::atomic::Ordering::SeqCst),
            entity
                .sync_velocity
                .load(std::sync::atomic::Ordering::SeqCst),
        ));
    }
    if marker.0 != marker_center {
        return Err("Missing the marker after the post-packet correction".into());
    }
    if entity.velocity.load() != Vector3::default()
        || calls.load(std::sync::atomic::Ordering::SeqCst) != 1
        || entity
            .sync_velocity
            .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err("PacketSentEvent left client and server motion out of sync".into());
    }
    Ok(())
}

async fn check_self_motion_hook_supersession(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let entity = player.get_entity();
    let (velocity_calls, velocity_enabled) =
        register_velocity_script(server, &player, &[VelocityAction::OverrideAbsolute]);
    let packet_calls = Arc::new(AtomicUsize::new(0));
    let packet_enabled = Arc::new(AtomicBool::new(true));
    server.plugin_manager.register_blocking(
        Arc::new(ZeroVelocityOnEntityMotionPacket {
            calls: packet_calls.clone(),
            enabled: packet_enabled.clone(),
            player_id: player.entity_id(),
        }),
        EventPriority::Normal,
        None,
    );

    world.explode(center, 6.0, ExplosionInteraction::None);
    velocity_enabled.store(false, std::sync::atomic::Ordering::SeqCst);
    packet_enabled.store(false, std::sync::atomic::Ordering::SeqCst);

    let marker_center = center.add_raw(10.0, 0.0, 0.0);
    world.explode(marker_center, 1.0, ExplosionInteraction::None);
    let mut motions = Vec::new();
    let mut saw_explosion = false;
    loop {
        match next_entity_motion_or_explosion(bot, player.entity_id()).await? {
            OwnMotionOrExplosion::Motion(motion) => motions.push(motion),
            OwnMotionOrExplosion::Explosion(packet) if packet.0 == center => {
                saw_explosion = true;
                if packet.2.is_some() {
                    return Err(format!(
                        "The absolute velocity override was serialized as an impulse: {packet:?}"
                    ));
                }
            }
            OwnMotionOrExplosion::Explosion(packet) if packet.0 == marker_center => {
                if !saw_explosion {
                    return Err("The self-motion hook scenario missed its explosion".into());
                }
                break;
            }
            OwnMotionOrExplosion::Explosion(packet) => {
                return Err(format!(
                    "Unexpected explosion in the self-motion hook scenario: {packet:?}"
                ));
            }
        }
    }

    if motions.as_slice() != [Vector3::default()] {
        return Err(format!(
            "The self-motion hook left stale client motion: {motions:?}"
        ));
    }
    if entity.velocity.load() != Vector3::default()
        || velocity_calls.load(std::sync::atomic::Ordering::SeqCst) != 2
        || packet_calls.load(std::sync::atomic::Ordering::SeqCst) != 2
    {
        return Err(format!(
            "The self-motion hook left inconsistent state: velocity {:?}, velocity calls {}, packet calls {}",
            entity.velocity.load(),
            velocity_calls.load(std::sync::atomic::Ordering::SeqCst),
            packet_calls.load(std::sync::atomic::Ordering::SeqCst),
        ));
    }
    Ok(())
}

async fn check_cancelled_explosion_with_new_motion(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let enabled = Arc::new(AtomicBool::new(true));
    server.plugin_manager.register_blocking(
        Arc::new(CancelExplosionAndQueueMotion {
            calls: calls.clone(),
            enabled: enabled.clone(),
            player_id: player.entity_id(),
            center,
        }),
        EventPriority::Normal,
        None,
    );

    world.explode(center, 6.0, ExplosionInteraction::None);
    enabled.store(false, std::sync::atomic::Ordering::SeqCst);

    let marker_center = center.add_raw(0.0, 20.0, 0.0);
    world.explode(marker_center, 1.0, ExplosionInteraction::None);
    let motions = collect_motions_until_explosion(bot, player.entity_id(), marker_center).await?;
    if motions.as_slice() != [Vector3::default()] {
        return Err(format!(
            "The cancelled explosion queued duplicate motion: {motions:?}"
        ));
    }
    if calls.load(std::sync::atomic::Ordering::SeqCst) != 1 {
        return Err(format!(
            "The cancelled explosion hook ran {} times instead of once",
            calls.load(std::sync::atomic::Ordering::SeqCst)
        ));
    }
    Ok(())
}

async fn check_equal_motion_from_packet_hook(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let enabled = Arc::new(AtomicBool::new(true));
    server.plugin_manager.register_blocking(
        Arc::new(EqualMotionOnPacketSent {
            calls: calls.clone(),
            enabled: enabled.clone(),
            player_id: player.entity_id(),
            center,
            velocity: STANDING_KNOCKBACK,
        }),
        EventPriority::Normal,
        None,
    );

    world.explode(center, 6.0, ExplosionInteraction::None);
    enabled.store(false, std::sync::atomic::Ordering::SeqCst);

    let marker_center = center.add_raw(0.0, 21.0, 0.0);
    world.explode(marker_center, 1.0, ExplosionInteraction::None);
    let events = collect_events_until_marker(
        bot,
        player.entity_id(),
        marker_center,
        3,
        "equal PacketSentEvent motion",
    )
    .await?;
    let [
        OwnMotionOrExplosion::Motion(first_motion),
        OwnMotionOrExplosion::Explosion(explosion),
        OwnMotionOrExplosion::Explosion(marker),
    ] = events.as_slice()
    else {
        return Err(format!(
            "Equal PacketSentEvent motion had an unexpected event order: {events:?}"
        ));
    };
    if (*first_motion - STANDING_KNOCKBACK).length_squared()
        > MOTION_BARRIER_TOLERANCE * MOTION_BARRIER_TOLERANCE
    {
        return Err(format!(
            "Equal PacketSentEvent motion was not reconciled: {events:?}"
        ));
    }
    let (_, _, impulse) = *explosion;
    if impulse.is_some() {
        return Err(format!(
            "The equal-motion explosion kept its superseded impulse: {impulse:?}"
        ));
    }
    if marker.0 != marker_center {
        return Err(format!(
            "The equal-motion scenario received the wrong marker explosion: {marker:?}"
        ));
    }
    if calls.load(std::sync::atomic::Ordering::SeqCst) != 1 {
        return Err(format!(
            "The equal-motion PacketSentEvent hook ran {} times instead of once",
            calls.load(std::sync::atomic::Ordering::SeqCst)
        ));
    }
    Ok(())
}

async fn check_nested_additive_after_packet_hook_motion(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let enabled = Arc::new(AtomicBool::new(true));
    let nested_center = center.add_raw(2.0, 0.0, 0.0);
    server.plugin_manager.register_blocking(
        Arc::new(NestedExplosionAfterMotionOnPacketSent {
            calls: calls.clone(),
            enabled: enabled.clone(),
            player_id: player.entity_id(),
            outer_center: center,
            nested_center,
            velocity: MOTION_BARRIER,
        }),
        EventPriority::Normal,
        None,
    );

    world.explode(center, 6.0, ExplosionInteraction::None);
    enabled.store(false, std::sync::atomic::Ordering::SeqCst);

    let marker_center = center.add_raw(0.0, 22.0, 0.0);
    world.explode(marker_center, 1.0, ExplosionInteraction::None);
    let events = collect_events_until_marker(
        bot,
        player.entity_id(),
        marker_center,
        4,
        "nested additive explosion",
    )
    .await?;
    let [
        OwnMotionOrExplosion::Motion(absolute_motion),
        OwnMotionOrExplosion::Explosion(nested),
        OwnMotionOrExplosion::Explosion(outer),
        OwnMotionOrExplosion::Explosion(marker),
    ] = events.as_slice()
    else {
        return Err(format!(
            "Nested additive explosion had an unexpected event order: {events:?}"
        ));
    };
    if (*absolute_motion - MOTION_BARRIER).length_squared()
        > MOTION_BARRIER_TOLERANCE * MOTION_BARRIER_TOLERANCE
    {
        return Err(format!(
            "Nested additive explosion did not send the hook motion: {events:?}"
        ));
    }
    let _nested_impulse = nested
        .2
        .ok_or("The nested explosion did not carry an impulse")?;
    if nested.0 != nested_center {
        return Err(format!(
            "The nested explosion had the wrong center: {nested:?}"
        ));
    }
    if outer.0 != center {
        return Err(format!(
            "The outer explosion had the wrong center: {outer:?}"
        ));
    }
    if outer.2.is_some() {
        return Err(format!(
            "The outer explosion kept its superseded impulse: {outer:?}"
        ));
    }
    if (*absolute_motion - MOTION_BARRIER).length_squared()
        > MOTION_BARRIER_TOLERANCE * MOTION_BARRIER_TOLERANCE
    {
        return Err(format!(
            "The nested additive explosion changed the earlier absolute motion: expected {MOTION_BARRIER:?}, got {absolute_motion:?}"
        ));
    }
    if marker.0 != marker_center {
        return Err(format!(
            "The nested additive scenario received the wrong marker explosion: {marker:?}"
        ));
    }
    if calls.load(std::sync::atomic::Ordering::SeqCst) != 1 {
        return Err(format!(
            "The nested additive PacketSentEvent hook ran {} times instead of once",
            calls.load(std::sync::atomic::Ordering::SeqCst)
        ));
    }
    Ok(())
}

async fn check_nested_additive_preserves_prediction(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let enabled = Arc::new(AtomicBool::new(true));
    let nested_center = center.add_raw(2.0, 0.0, 0.0);
    server.plugin_manager.register_blocking(
        Arc::new(NestedExplosionOnPacketSent {
            calls: calls.clone(),
            enabled: enabled.clone(),
            player_id: player.entity_id(),
            outer_center: center,
            nested_center,
        }),
        EventPriority::Normal,
        None,
    );

    world.explode(center, 6.0, ExplosionInteraction::None);
    enabled.store(false, std::sync::atomic::Ordering::SeqCst);

    let marker_center = center.add_raw(0.0, 23.0, 0.0);
    world.explode(marker_center, 1.0, ExplosionInteraction::None);
    let events = collect_events_until_marker(
        bot,
        player.entity_id(),
        marker_center,
        3,
        "nested additive prediction",
    )
    .await?;
    let [
        OwnMotionOrExplosion::Explosion(nested),
        OwnMotionOrExplosion::Explosion(outer),
        OwnMotionOrExplosion::Explosion(marker),
    ] = events.as_slice()
    else {
        return Err(format!(
            "Nested additive prediction had an unexpected event order: {events:?}"
        ));
    };
    if nested.0 != nested_center || outer.0 != center || marker.0 != marker_center {
        return Err(format!(
            "Nested additive prediction had the wrong explosion centers: {events:?}"
        ));
    }
    if nested.2.is_none() || outer.2.is_none() {
        return Err(format!(
            "Nested additive prediction lost an explosion impulse: {events:?}"
        ));
    }
    if calls.load(std::sync::atomic::Ordering::SeqCst) != 1 {
        return Err(format!(
            "The nested additive prediction hook ran {} times instead of once",
            calls.load(std::sync::atomic::Ordering::SeqCst)
        ));
    }
    Ok(())
}

async fn check_nested_additive_during_correction(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let enabled = Arc::new(AtomicBool::new(true));
    let phase = Arc::new(AtomicUsize::new(0));
    let nested_center = center.add_raw(2.0, 0.0, 0.0);
    server.plugin_manager.register_blocking(
        Arc::new(NestedExplosionDuringCorrectionOnPacketSent {
            calls: calls.clone(),
            enabled: enabled.clone(),
            phase: phase.clone(),
            player_id: player.entity_id(),
            outer_center: center,
            nested_center,
            velocity: MOTION_BARRIER,
        }),
        EventPriority::Normal,
        None,
    );

    world.explode(center, 6.0, ExplosionInteraction::None);
    enabled.store(false, std::sync::atomic::Ordering::SeqCst);

    let marker_center = center.add_raw(0.0, 24.0, 0.0);
    world.explode(marker_center, 1.0, ExplosionInteraction::None);
    let events = collect_events_until_marker(
        bot,
        player.entity_id(),
        marker_center,
        4,
        "nested additive correction",
    )
    .await?;
    let [
        OwnMotionOrExplosion::Explosion(nested),
        OwnMotionOrExplosion::Motion(absolute_motion),
        OwnMotionOrExplosion::Explosion(outer),
        OwnMotionOrExplosion::Explosion(marker),
    ] = events.as_slice()
    else {
        return Err(format!(
            "Nested additive correction had an unexpected event order: {events:?}"
        ));
    };
    let nested_impulse = nested
        .2
        .ok_or("The nested correction explosion did not carry an impulse")?;
    let expected_motion = MOTION_BARRIER + nested_impulse;
    if (*absolute_motion - expected_motion).length_squared()
        > MOTION_BARRIER_TOLERANCE * MOTION_BARRIER_TOLERANCE
    {
        return Err(format!(
            "Nested additive correction erased the nested impulse: {events:?}"
        ));
    }
    if outer.0 != center || nested.0 != nested_center || marker.0 != marker_center {
        return Err(format!(
            "Nested additive correction had the wrong explosion centers: {events:?}"
        ));
    }
    if outer.2.is_some() {
        return Err(format!(
            "The outer explosion kept its superseded impulse: {outer:?}"
        ));
    }
    if calls.load(std::sync::atomic::Ordering::SeqCst) != 1 {
        return Err(format!(
            "The nested correction hook ran {} times instead of once",
            calls.load(std::sync::atomic::Ordering::SeqCst)
        ));
    }
    Ok(())
}

async fn check_independent_hurt_mark_survives_absolute_delivery(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
) -> Result<(), String> {
    let player = prepare_absolute_motion_scenario(
        server,
        bot,
        world,
        center,
        center.add_raw(-1.0, 0.0, 0.0),
        true,
    )
    .await?;
    let entity = player.get_entity();
    let previous_gamemode = player.gamemode.load();
    player.set_gamemode(GameMode::Creative);
    player.set_flying(true);

    let result = async {
        let applied = Arc::new(AtomicBool::new(false));
        let accepted_velocity = Arc::new(Mutex::new(None));
        server.plugin_manager.register_blocking(
            Arc::new(ApplyKnockbackFromEntityEvent {
                player_id: player.entity_id(),
                applied: applied.clone(),
                accepted_velocity,
            }),
            EventPriority::Normal,
            None,
        );
        let (calls, enabled) = register_velocity_script(server, &player, &[VelocityAction::Allow]);

        world.explode(center, 6.0, ExplosionInteraction::None);
        if !applied.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("The independent knockback listener did not run".into());
        }
        if !entity
            .sync_velocity
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err("Absolute explosion delivery cleared the independent hurt mark".into());
        }

        player.send_velocity_changes();
        enabled.store(false, std::sync::atomic::Ordering::SeqCst);
        if calls.load(std::sync::atomic::Ordering::SeqCst) != 2 {
            return Err(format!(
                "The independent hurt mark did not fire PlayerVelocityEvent: calls {}",
                calls.load(std::sync::atomic::Ordering::SeqCst)
            ));
        }
        if entity
            .sync_velocity
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err("The independent hurt mark remained pending after its flush".into());
        }
        Ok(())
    }
    .await;

    player.set_flying(false);
    player.set_gamemode(previous_gamemode);
    result
}

async fn teleport_bot_to(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    player: &Player,
    position: Vector3<f64>,
    on_ground: bool,
) -> Result<(), String> {
    player.teleport(position, None, None, player.world());
    confirm_teleport(bot, position).await?;
    server.tick();
    player
        .get_entity()
        .on_ground
        .store(on_ground, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

async fn confirm_teleport(bot: &mut HeadlessBot, position: Vector3<f64>) -> Result<(), String> {
    let position_id = CPlayerPosition::to_id(CURRENT_MC_VERSION);
    loop {
        let raw = bot.next_packet().await?;
        if raw.id != position_id {
            continue;
        }
        let mut payload = &raw.payload[..];
        let packet = CPlayerPosition::read(&mut payload, &CURRENT_MC_VERSION)
            .map_err(|error| format!("Failed to read teleport: {error}"))?;
        bot.send_packet(&SConfirmTeleport {
            teleport_id: packet.teleport_id,
            position: packet.position,
            yaw: packet.yaw,
            pitch: packet.pitch,
        })
        .await?;
        bot.position = packet.position;
        bot.yaw = packet.yaw;
        bot.pitch = packet.pitch;
        if packet.position == position {
            return Ok(());
        }
    }
}

async fn prepare_absolute_motion_scenario(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    world: &Arc<World>,
    center: Vector3<f64>,
    position: Vector3<f64>,
    on_ground: bool,
) -> Result<Arc<Player>, String> {
    let player = server
        .get_player_by_name("TestBot2")
        .ok_or("Missing TestBot2")?;
    player.living_entity.reset_state();
    player.teleport(position, None, None, world.clone());
    confirm_teleport(bot, position).await?;
    server.tick();
    player
        .get_entity()
        .on_ground
        .store(on_ground, std::sync::atomic::Ordering::Relaxed);

    let marker_center = center.add_raw(0.0, 17.0, 0.0);
    world.explode(marker_center, 1.0, ExplosionInteraction::None);
    loop {
        let (packet_center, _, _) = next_explosion_packet(bot)
            .await
            .map_err(|error| format!("Waiting for setup marker: {error}"))?;
        if packet_center == marker_center {
            break;
        }
    }
    drain_pending_motion(bot, &player).await?;

    let entity = player.get_entity();
    player.set_health(200.0);
    entity.velocity.store(Vector3::default());
    entity.last_sent_velocity.store(Vector3::default());
    entity
        .sync_velocity
        .store(false, std::sync::atomic::Ordering::SeqCst);
    player
        .living_entity
        .hurt_cooldown
        .store(0, std::sync::atomic::Ordering::Relaxed);
    player.living_entity.last_damage_taken.store(0.0);
    Ok(player)
}

fn register_zero_velocity_handler(
    server: &Arc<Server>,
    player: &Player,
    timing: AbsoluteMotionTiming,
) -> (Arc<AtomicUsize>, Arc<AtomicBool>, ExplosionInteraction) {
    let calls = Arc::new(AtomicUsize::new(0));
    let enabled = Arc::new(AtomicBool::new(true));
    let interaction = match timing {
        AbsoluteMotionTiming::BlockExplode => {
            server.plugin_manager.register_blocking(
                Arc::new(ZeroVelocityOnBlockExplode {
                    calls: calls.clone(),
                    enabled: enabled.clone(),
                }),
                EventPriority::Normal,
                None,
            );
            ExplosionInteraction::Block
        }
        AbsoluteMotionTiming::EntityKnockback => {
            server.plugin_manager.register_blocking(
                Arc::new(ZeroVelocityOnEntityKnockback {
                    calls: calls.clone(),
                    enabled: enabled.clone(),
                    player_id: player.entity_id(),
                }),
                EventPriority::Normal,
                None,
            );
            ExplosionInteraction::None
        }
        AbsoluteMotionTiming::PlayerVelocity => {
            server.plugin_manager.register_blocking(
                Arc::new(ScriptedPlayerVelocity {
                    actions: &[VelocityAction::Zero, VelocityAction::Allow],
                    calls: calls.clone(),
                    enabled: enabled.clone(),
                    player_id: player.entity_id(),
                    nested_velocity: None,
                }),
                EventPriority::Normal,
                None,
            );
            ExplosionInteraction::None
        }
    };
    (calls, enabled, interaction)
}

fn register_velocity_script(
    server: &Arc<Server>,
    player: &Player,
    actions: &'static [VelocityAction],
) -> (Arc<AtomicUsize>, Arc<AtomicBool>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let enabled = Arc::new(AtomicBool::new(true));
    server.plugin_manager.register_blocking(
        Arc::new(ScriptedPlayerVelocity {
            actions,
            calls: calls.clone(),
            enabled: enabled.clone(),
            player_id: player.entity_id(),
            nested_velocity: None,
        }),
        EventPriority::Normal,
        None,
    );
    (calls, enabled)
}

async fn detonate_crystal(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    player: &Arc<Player>,
    world: &Arc<World>,
    center: Vector3<f64>,
    expected_knockback: Vector3<f64>,
) -> Result<(), String> {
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

    let (packet_center, knockback) = next_explosion(bot).await?;
    if packet_center != center {
        return Err(format!(
            "Explosion center mismatch: expected {center:?}, got {packet_center:?}"
        ));
    }
    if (knockback.x - expected_knockback.x).abs() > 1.0e-6
        || (knockback.y - expected_knockback.y).abs() > 1.0e-6
        || (knockback.z - expected_knockback.z).abs() > 1.0e-6
    {
        return Err(format!(
            "Explosion knockback mismatch: expected {expected_knockback:?}, got {knockback:?}"
        ));
    }
    server.tick();
    Ok(())
}

async fn next_own_motion(bot: &mut HeadlessBot, entity_id: i32) -> Result<Vector3<f64>, String> {
    let motion_id = CEntityVelocity::to_id(CURRENT_MC_VERSION);
    let explosion_id = CExplosion::to_id(CURRENT_MC_VERSION);
    loop {
        let packet = bot.next_packet().await?;
        if packet.id == explosion_id {
            return Err("Received CExplosion while waiting for absolute self-motion".into());
        }
        if packet.id != motion_id {
            continue;
        }

        let mut payload = &packet.payload[..];
        let packet_entity_id = VarInt::decode(&mut payload)
            .map_err(|err| format!("Failed to read motion entity ID: {err}"))?;
        let motion = LpVector3d::read(&mut payload)
            .map_err(|err| format!("Failed to read motion vector: {err}"))?
            .0;
        if packet_entity_id.0 == entity_id {
            return Ok(motion);
        }
    }
}

async fn next_own_motion_or_explosion(
    bot: &mut HeadlessBot,
    entity_id: i32,
) -> Result<OwnMotionOrExplosion, String> {
    next_entity_motion_or_explosion(bot, entity_id).await
}

async fn next_entity_motion_or_explosion(
    bot: &mut HeadlessBot,
    entity_id: i32,
) -> Result<OwnMotionOrExplosion, String> {
    let motion_id = CEntityVelocity::to_id(CURRENT_MC_VERSION);
    let explosion_id = CExplosion::to_id(CURRENT_MC_VERSION);
    loop {
        let packet = bot.next_packet().await?;
        if packet.id == explosion_id {
            return Ok(OwnMotionOrExplosion::Explosion(decode_explosion_packet(
                &packet.payload,
            )?));
        }
        if packet.id != motion_id {
            continue;
        }
        let mut payload = &packet.payload[..];
        let packet_entity_id = VarInt::decode(&mut payload)
            .map_err(|err| format!("Failed to read motion entity ID: {err}"))?;
        let motion = LpVector3d::read(&mut payload)
            .map_err(|err| format!("Failed to read motion vector: {err}"))?
            .0;
        if packet_entity_id.0 == entity_id {
            return Ok(OwnMotionOrExplosion::Motion(motion));
        }
    }
}

async fn collect_motions_until_explosion(
    bot: &mut HeadlessBot,
    entity_id: i32,
    marker: Vector3<f64>,
) -> Result<Vec<Vector3<f64>>, String> {
    let mut motions = Vec::new();
    loop {
        match next_entity_motion_or_explosion(bot, entity_id).await? {
            OwnMotionOrExplosion::Motion(motion) => motions.push(motion),
            OwnMotionOrExplosion::Explosion(packet) if packet.0 == marker => return Ok(motions),
            OwnMotionOrExplosion::Explosion(packet) => {
                return Err(format!(
                    "Unexpected explosion while waiting for marker {marker:?}: center {:?}",
                    packet.0
                ));
            }
        }
    }
}

async fn collect_events_until_marker(
    bot: &mut HeadlessBot,
    entity_id: i32,
    marker: Vector3<f64>,
    expected_events: usize,
    scenario: &str,
) -> Result<Vec<OwnMotionOrExplosion>, String> {
    let mut events = Vec::with_capacity(expected_events);
    while events.len() < expected_events {
        match next_entity_motion_or_explosion(bot, entity_id).await? {
            OwnMotionOrExplosion::Explosion(packet) if packet.0 == marker => {
                events.push(OwnMotionOrExplosion::Explosion(packet));
                break;
            }
            event => events.push(event),
        }
    }
    if events.len() != expected_events {
        return Err(format!(
            "The {scenario} received only {} events before its marker: {events:?}",
            events.len()
        ));
    }
    Ok(events)
}

async fn check_cancelled_motion_stream(
    bot: &mut HeadlessBot,
    entity_id: i32,
    explosion_center: Vector3<f64>,
    final_marker: Vector3<f64>,
    stream_name: &str,
) -> Result<(), String> {
    let mut saw_explosion = false;
    loop {
        match next_entity_motion_or_explosion(bot, entity_id).await? {
            OwnMotionOrExplosion::Motion(motion) => {
                return Err(format!(
                    "The {stream_name} received motion after the cancelled PlayerVelocityEvent: {motion:?}"
                ));
            }
            OwnMotionOrExplosion::Explosion(packet) if packet.0 == explosion_center => {
                if packet.2.is_some() {
                    return Err(format!(
                        "The cancelled explosion carried knockback to the {stream_name}: {packet:?}"
                    ));
                }
                saw_explosion = true;
            }
            OwnMotionOrExplosion::Explosion(packet) if packet.0 == final_marker => {
                if !saw_explosion {
                    return Err(format!(
                        "The {stream_name} did not receive the cancelled explosion before its marker"
                    ));
                }
                return Ok(());
            }
            OwnMotionOrExplosion::Explosion(packet) => {
                return Err(format!(
                    "Unexpected explosion on the {stream_name} while checking cancellation: {packet:?}"
                ));
            }
        }
    }
}

async fn drain_pending_motion(bot: &mut HeadlessBot, player: &Player) -> Result<(), String> {
    player.send_own_velocity(MOTION_BARRIER);
    loop {
        let motion = next_own_motion(bot, player.entity_id()).await?;
        if (motion - MOTION_BARRIER).length_squared()
            < MOTION_BARRIER_TOLERANCE * MOTION_BARRIER_TOLERANCE
        {
            return Ok(());
        }
    }
}

async fn next_explosion(bot: &mut HeadlessBot) -> Result<(Vector3<f64>, Vector3<f64>), String> {
    let (center, radius, knockback) = next_explosion_packet(bot).await?;
    if radius != 6.0 {
        return Err(format!(
            "Expected an End Crystal explosion, got radius {radius}"
        ));
    }
    let knockback = knockback.ok_or("Explosion packet had no knockback for the hit player")?;
    Ok((center, knockback))
}

async fn next_explosion_packet(bot: &mut HeadlessBot) -> Result<DecodedExplosionPacket, String> {
    let explosion_id = CExplosion::to_id(CURRENT_MC_VERSION);
    let packet = loop {
        let packet = bot.next_packet().await?;
        if packet.id == explosion_id {
            break packet;
        }
    };

    decode_explosion_packet(&packet.payload)
}

fn decode_explosion_packet(packet_payload: &[u8]) -> Result<DecodedExplosionPacket, String> {
    let mut payload = packet_payload;
    if payload.len() < 33 {
        return Err("Explosion packet ended before the knockback flag".into());
    }
    let center = Vector3::new(payload.get_f64(), payload.get_f64(), payload.get_f64());
    let radius = payload.get_f32();
    let _block_count = payload.get_i32();
    let has_knockback = payload.get_u8() != 0;
    if has_knockback && payload.len() < 24 {
        return Err("Explosion packet ended inside the knockback vector".into());
    }
    let knockback = has_knockback
        .then(|| Vector3::new(payload.get_f64(), payload.get_f64(), payload.get_f64()));
    if knockback.is_some_and(|knockback| {
        !knockback.x.is_finite() || !knockback.y.is_finite() || !knockback.z.is_finite()
    }) {
        return Err("Explosion knockback was not finite".into());
    }
    Ok((center, radius, knockback))
}
