//! Sound packets sent from `World` to nearby players.

use crate::world::World;
use crate::world::chunker::is_within_chebyshev_distance;
use crate::{
    entity::{EntityBase, player::Player},
    net::ClientPlatform,
};
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_protocol::codec::data_component::data_to_proto_sound;
use pumpkin_protocol::{
    IdOr, bedrock::client::level_sound_event::CLevelSoundEvent, codec::var_int::VarInt,
    java::client::play::CSoundEffect,
};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_util::random::RandomImpl;
use rand::{RngExt, rng};

impl World {
    pub fn play_sound(&self, sound: Sound, category: SoundCategory, position: &Vector3<f64>) {
        self.play_sound_raw(sound as u16, category, position, 1.0, 1.0);
    }

    pub fn play_sound_event(
        &self,
        sound: &pumpkin_data::data_component_impl::IdOr<
            pumpkin_data::data_component_impl::SoundEvent,
        >,
        category: SoundCategory,
        position: &Vector3<f64>,
    ) {
        self.play_sound_event_fine(sound, category, position, 1.0, 1.0);
    }

    pub fn play_sound_event_fine(
        &self,
        sound: &pumpkin_data::data_component_impl::IdOr<
            pumpkin_data::data_component_impl::SoundEvent,
        >,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        let seed = rng().random::<i64>();
        let packet = CSoundEffect::new(
            data_to_proto_sound(sound),
            category,
            position,
            volume,
            pitch,
            seed,
        );
        self.broadcast_packet_all(&packet);
    }

    pub fn play_sound_event_expect(
        &self,
        player: &Player,
        sound: &pumpkin_data::data_component_impl::IdOr<
            pumpkin_data::data_component_impl::SoundEvent,
        >,
        category: SoundCategory,
        position: &Vector3<f64>,
    ) {
        self.play_sound_event_fine_expect(player, sound, category, position, 1.0, 1.0);
    }

    pub fn play_sound_event_fine_expect(
        &self,
        player: &Player,
        sound: &pumpkin_data::data_component_impl::IdOr<
            pumpkin_data::data_component_impl::SoundEvent,
        >,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        let seed = rng().random::<i64>();
        let packet = CSoundEffect::new(
            data_to_proto_sound(sound),
            category,
            position,
            volume,
            pitch,
            seed,
        );
        self.broadcast_packet_except(&[player.gameprofile.id], &packet);
    }

    pub fn play_sound_fine(
        &self,
        sound: Sound,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        self.play_sound_raw(sound as u16, category, position, volume, pitch);
    }

    /// Plays a custom sound event by identifier for all players in range.
    pub fn play_custom_sound(
        &self,
        sound_name: &str,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        let seed = rand::random::<i64>();
        let packet = CSoundEffect::new(
            pumpkin_protocol::IdOr::Value(pumpkin_protocol::SoundEvent {
                sound_name: sound_name.into(),
                range: None,
            }),
            category,
            position,
            volume,
            pitch,
            seed,
        );
        self.broadcast_packet_all(&packet);
    }

    /// Plays a Bedrock level sound for players close enough to hear it.
    pub fn play_bedrock_level_sound(
        &self,
        sound_id: &str,
        position: &Vector3<f64>,
        extra_data: i32,
    ) {
        self.broadcast_bedrock_level_sound(sound_id, position, extra_data, "");
    }

    /// Plays a Bedrock level sound that the client resolves from the actor's sound definitions.
    pub fn play_bedrock_actor_sound(
        &self,
        sound_id: &str,
        position: &Vector3<f64>,
        actor_identifier: &str,
    ) {
        self.broadcast_bedrock_level_sound(sound_id, position, -1, actor_identifier);
    }

    fn broadcast_bedrock_level_sound(
        &self,
        sound_id: &str,
        position: &Vector3<f64>,
        extra_data: i32,
        actor_identifier: &str,
    ) {
        let packet = CLevelSoundEvent {
            sound_event: sound_id.to_string(),
            position: Vector3::new(position.x as f32, position.y as f32, position.z as f32),
            data: VarInt(extra_data),
            actor_identifier: actor_identifier.to_string(),
            is_baby: false,
            is_global: false,
            actor_unique_id: 0,
            fire_at_position: None,
        };
        let chunk_pos = BlockPos::floored_v(*position).chunk_position();
        let pad = 32.0;
        let players = self.players.load_full();
        self.entity_index.for_each_player_in_xz(
            &players,
            position.x - pad,
            position.x + pad,
            position.z - pad,
            position.z + pad,
            |player| {
                if is_within_chebyshev_distance(chunk_pos, player.get_entity().chunk_pos.load(), 1)
                    && let ClientPlatform::Bedrock(client) = player.client.as_ref()
                    && let Ok(data) = client.serialize_packet(&packet)
                {
                    client.try_enqueue_packet(data);
                }
            },
        );
    }

    pub fn play_sound_expect(
        &self,
        player: &Player,
        sound: Sound,
        category: SoundCategory,
        position: &Vector3<f64>,
    ) {
        self.play_sound_raw_expect(player, sound as u16, category, position, 1.0, 1.0);
    }

    pub fn play_sound_raw(
        &self,
        sound_id: u16,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        let seed = rand::rng().random::<i64>();
        self.play_sound_raw_with_seed(sound_id, category, position, volume, pitch, seed);
    }

    fn broadcast_sound_in_range(
        &self,
        packet: &CSoundEffect,
        position: &Vector3<f64>,
        volume: f32,
        except: Option<uuid::Uuid>,
    ) {
        let volume_f64 = f64::from(volume.max(1.0));
        let audible_chunks = if volume_f64.is_finite() {
            volume_f64.ceil().min(f64::from(i32::MAX)) as i32
        } else {
            i32::MAX
        };
        let chunk_pos = BlockPos::floored_v(*position).chunk_position();
        let pad = (f64::from(audible_chunks) + 1.0) * 16.0;

        let players = self.players.load_full();
        let mut recipients = Vec::new();
        self.entity_index.for_each_player_in_xz(
            &players,
            position.x - pad,
            position.x + pad,
            position.z - pad,
            position.z + pad,
            |p| {
                if except.is_some_and(|id| p.gameprofile.id == id) {
                    return;
                }
                let center = p.get_entity().chunk_pos.load();
                if is_within_chebyshev_distance(chunk_pos, center, audible_chunks) {
                    recipients.push(p.clone());
                }
            },
        );

        Self::broadcast_java_players(packet, recipients.iter());
    }

    pub fn play_sound_raw_with_seed(
        &self,
        sound_id: u16,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
        seed: i64,
    ) {
        let packet = CSoundEffect::new(IdOr::Id(sound_id), category, position, volume, pitch, seed);
        self.broadcast_sound_in_range(&packet, position, volume, None);
    }

    pub fn play_sound_raw_expect(
        &self,
        player: &Player,
        sound_id: u16,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        let seed = rand::rng().random::<i64>();
        let packet = CSoundEffect::new(IdOr::Id(sound_id), category, position, volume, pitch, seed);
        self.broadcast_sound_in_range(&packet, position, volume, Some(player.gameprofile.id));
    }

    pub(crate) fn play_block_toggle_sound(&self, sound: Sound, position: BlockPos) {
        let sample = self
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_f32();
        self.play_sound_fine(
            sound,
            SoundCategory::Blocks,
            &position.to_centered_f64(),
            1.0,
            sample * 0.1 + 0.9,
        );
    }

    pub fn play_block_sound(&self, sound: Sound, category: SoundCategory, position: BlockPos) {
        let new_vec = Vector3::new(
            f64::from(position.0.x) + 0.5,
            f64::from(position.0.y) + 0.5,
            f64::from(position.0.z) + 0.5,
        );
        self.play_sound(sound, category, &new_vec);
    }

    pub fn play_block_sound_expect(
        &self,
        player: &Player,
        sound: Sound,
        category: SoundCategory,
        position: BlockPos,
    ) {
        let new_vec = Vector3::new(
            f64::from(position.0.x) + 0.5,
            f64::from(position.0.y) + 0.5,
            f64::from(position.0.z) + 0.5,
        );
        self.play_sound_expect(player, sound, category, &new_vec);
    }
}
