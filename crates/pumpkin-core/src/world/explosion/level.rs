//! `World` entry points that create and run explosions (vanilla `Level.explode`).

use std::sync::Arc;

use pumpkin_protocol::java::client::play::CExplosion;
use pumpkin_protocol::{IdOr, SoundEvent, codec::var_int::VarInt};
use pumpkin_util::math::vector3::Vector3;

use crate::entity::EntityBase;

use crate::world::World;
use crate::world::explosion::{
    BlockInteraction, Explosion, ExplosionDamageCalculator, ExplosionInteraction,
};

impl World {
    pub fn explode(
        self: &Arc<Self>,
        position: Vector3<f64>,
        power: f32,
        interaction: ExplosionInteraction,
    ) {
        let explosion = Explosion::new(power, position, self.get_block_interaction(interaction));
        self.run_explosion(&explosion);
    }

    /// Explodes at `position` with `source` as the entity that exploded.
    pub fn explode_from(
        self: &Arc<Self>,
        source: &dyn EntityBase,
        position: Vector3<f64>,
        power: f32,
        interaction: ExplosionInteraction,
    ) {
        let explosion = Explosion::new(power, position, self.get_block_interaction(interaction))
            .with_source(source);
        self.run_explosion(&explosion);
    }

    pub fn explode_with_calculator(
        self: &Arc<Self>,
        position: Vector3<f64>,
        power: f32,
        interaction: ExplosionInteraction,
        damage_calculator: Option<Arc<dyn ExplosionDamageCalculator>>,
    ) {
        let mut explosion =
            Explosion::new(power, position, self.get_block_interaction(interaction));
        if let Some(calc) = damage_calculator {
            explosion = explosion.with_damage_calculator(calc);
        }
        self.run_explosion(&explosion);
    }

    #[must_use]
    pub fn get_block_interaction(&self, interaction: ExplosionInteraction) -> BlockInteraction {
        let game_rules = &self.level_info.load().game_rules;
        match interaction {
            ExplosionInteraction::None => BlockInteraction::Keep,
            ExplosionInteraction::Block => {
                Self::get_destroy_type(game_rules.block_explosion_drop_decay)
            }
            ExplosionInteraction::Mob => {
                if game_rules.mob_griefing {
                    Self::get_destroy_type(game_rules.mob_explosion_drop_decay)
                } else {
                    BlockInteraction::Keep
                }
            }
            ExplosionInteraction::Tnt => {
                Self::get_destroy_type(game_rules.tnt_explosion_drop_decay)
            }
            ExplosionInteraction::Trigger => BlockInteraction::TriggerBlock,
        }
    }

    #[must_use]
    pub const fn get_destroy_type(drop_decay: bool) -> BlockInteraction {
        if drop_decay {
            BlockInteraction::DestroyWithDecay
        } else {
            BlockInteraction::Destroy
        }
    }

    pub fn run_explosion(self: &Arc<Self>, explosion: &Explosion<'_>) {
        let position = explosion.center();
        let power = explosion.power();
        let Some(block_count) = explosion.explode_inner(self) else {
            return;
        };
        let particle = explosion.particle();
        let sound = IdOr::<SoundEvent>::Id(explosion.sound() as u16);
        for player in self.players.load().iter() {
            if player.position().squared_distance_to_vec(&position) > 4096.0 {
                continue;
            }
            player.try_send_client_packet(&CExplosion::new(
                position,
                power,
                block_count as i32,
                None,
                VarInt(particle as i32),
                sound.clone(),
            ));
        }
    }
}
