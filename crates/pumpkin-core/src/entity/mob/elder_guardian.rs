//! What vanilla `ElderGuardian` adds on top of `Guardian`. The mob itself is a
//! [`GuardianEntity`](super::guardian::GuardianEntity).

use std::sync::atomic::Ordering;

use pumpkin_data::effect::StatusEffect;
use pumpkin_data::potion::Effect;
use pumpkin_protocol::java::client::play::{CGameEvent, GameEvent};

use crate::entity::effect::add_effect_to_players_around;
use crate::entity::mob::Mob;

const EFFECT_INTERVAL: i32 = 1200;
pub(super) const EFFECT_RADIUS: f64 = 50.0;
const EFFECT_DURATION: i32 = 6000;
const EFFECT_AMPLIFIER: u8 = 2;
const EFFECT_DISPLAY_LIMIT: i32 = 1200;
const HOME_RADIUS: i32 = 16;

/// Vanilla `ElderGuardian.customServerAiStep`.
pub fn custom_server_ai_step(guardian: &dyn Mob) {
    let mob_entity = guardian.get_mob_entity();
    let entity = &mob_entity.living_entity.entity;
    if !entity.is_alive() {
        return;
    }

    if (entity.tick_count.load(Ordering::Relaxed) + entity.entity_id) % EFFECT_INTERVAL == 0 {
        let mining_fatigue = Effect {
            effect_type: &StatusEffect::MINING_FATIGUE,
            duration: EFFECT_DURATION,
            amplifier: EFFECT_AMPLIFIER,
            ambient: false,
            show_particles: true,
            show_icon: true,
            blend: false,
        };
        let players = add_effect_to_players_around(
            &entity.world.load(),
            Some(guardian),
            entity.pos.load(),
            EFFECT_RADIUS,
            &mining_fatigue,
            EFFECT_DISPLAY_LIMIT,
        );
        let packet = CGameEvent::new(
            GameEvent::PlayElderGuardianMobAppearance,
            if entity.is_silent() { 0.0 } else { 1.0 },
        );
        for player in players {
            player.try_send_client_packet(&packet);
        }
    }

    if !mob_entity.has_position_target() {
        mob_entity.set_home_to(entity.block_pos.load(), HOME_RADIUS);
    }
}
