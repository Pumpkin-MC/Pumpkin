//! Particle packets sent from `World` to nearby players.

use crate::entity::EntityBase;
use crate::world::World;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_data::{BlockStateId, item_stack::ItemStack, particle::Particle};
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::{
    codec::item_stack_seralizer::ItemStackSerializer, java::client::play::CParticle,
};
use pumpkin_util::math::vector3::Vector3;

impl World {
    pub fn spawn_particle(
        &self,
        position: Vector3<f64>,
        offset: Vector3<f32>,
        max_speed: f32,
        particle_count: i32,
        particle: Particle,
    ) {
        let packet = CParticle::new(
            false,
            false,
            position,
            offset,
            max_speed,
            particle_count,
            VarInt(particle.to_id() as i32),
            &[],
        );
        self.broadcast_particle_in_range(&packet);
    }

    /// Spawns `minecraft:block` particles textured like the given block state.
    pub fn spawn_block_particle(
        &self,
        position: Vector3<f64>,
        offset: Vector3<f32>,
        max_speed: f32,
        particle_count: i32,
        state_id: u16,
    ) {
        let mut data = Vec::new();
        if VarInt(i32::from(state_id)).encode(&mut data).is_err() {
            return;
        }
        let packet = CParticle::new(
            false,
            false,
            position,
            offset,
            max_speed,
            particle_count,
            (pumpkin_data::particle::Particle::Block.to_id() as i32).into(),
            &data,
        );
        self.broadcast_particle_in_range(&packet);
    }

    pub fn spawn_block_crumble(
        &self,
        position: Vector3<f64>,
        offset: Vector3<f32>,
        particle_count: i32,
        state: BlockStateId,
    ) {
        let mut data = Vec::new();
        if VarInt(i32::from(state.as_u16())).encode(&mut data).is_err() {
            return;
        }
        let packet = CParticle::new(
            false,
            false,
            position,
            offset,
            0.0,
            particle_count,
            VarInt(Particle::BlockCrumble.to_id() as i32),
            &data,
        );
        self.broadcast_particle_in_range(&packet);
    }

    pub fn spawn_trail_particle(
        &self,
        position: Vector3<f64>,
        target: Vector3<f64>,
        color: i32,
        duration: i32,
        force: bool,
    ) {
        let mut data = Vec::with_capacity(33);
        data.extend_from_slice(&target.x.to_be_bytes());
        data.extend_from_slice(&target.y.to_be_bytes());
        data.extend_from_slice(&target.z.to_be_bytes());
        data.extend_from_slice(&color.to_be_bytes());
        if VarInt(duration).encode(&mut data).is_err() {
            return;
        }
        let packet = CParticle::new(
            force,
            force,
            position,
            Vector3::new(0.0, 0.0, 0.0),
            0.0,
            1,
            VarInt(Particle::Trail.to_id() as i32),
            &data,
        );
        self.broadcast_particle_in_range(&packet);
    }

    fn broadcast_particle_in_range(&self, packet: &CParticle<'_>) {
        let radius: f64 = if packet.force_spawn { 512.0 } else { 32.0 };
        let radius_sq = radius * radius;
        let pad = radius + 2.0;
        let players = self.players.load_full();
        let mut recipients = Vec::new();
        self.entity_index.for_each_player_in_xz(
            &players,
            packet.position.x - pad,
            packet.position.x + pad,
            packet.position.z - pad,
            packet.position.z + pad,
            |player| {
                if player
                    .get_entity()
                    .block_pos
                    .load()
                    .to_centered_f64()
                    .squared_distance_to_vec(&packet.position)
                    < radius_sq
                {
                    recipients.push(player.clone());
                }
            },
        );
        Self::broadcast_java_players(packet, recipients.iter());
    }

    /// Spawns `minecraft:item` particles textured like `stack`.
    pub fn spawn_item_particle(
        &self,
        position: Vector3<f64>,
        offset: Vector3<f32>,
        max_speed: f32,
        particle_count: i32,
        stack: &ItemStack,
    ) {
        let mut data = Vec::new();
        if ItemStackSerializer::from(stack.clone())
            .write_template_with_version(&mut data, &CURRENT_MC_VERSION)
            .is_err()
        {
            return;
        }
        let packet = CParticle::new(
            false,
            false,
            position,
            offset,
            max_speed,
            particle_count,
            (pumpkin_data::particle::Particle::Item.to_id() as i32).into(),
            &data,
        );
        self.broadcast_particle_in_range(&packet);
    }

    /// Spawns a cluster of particles in the world for all players in range.
    pub fn spawn_particles(
        &self,
        particle: pumpkin_data::particle::Particle,
        pos: Vector3<f64>,
        count: u32,
        offset: Vector3<f32>,
        max_speed: f32,
    ) {
        let packet = CParticle::new(
            false,
            false,
            pos,
            offset,
            max_speed,
            count as i32,
            (particle.to_id() as i32).into(),
            &[],
        );
        self.broadcast_particle_in_range(&packet);
    }
}
