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

use pumpkin_protocol::bedrock::client::play_sound::CPlaySound;
impl World {
    pub(crate) fn play_cart_use_sound(
        &self,
        actor: &Player,
        sound: &pumpkin_data::data_component_impl::IdOr<
            pumpkin_data::data_component_impl::SoundEvent,
        >,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        use pumpkin_data::data_component_impl::IdOr as DataSound;

        let (name, fixed_range) = match sound {
            DataSound::Id(id) => (id.to_name(), None),
            DataSound::Value(sound) => (sound.sound_name.as_str(), sound.range),
        };
        let range = f64::from(fixed_range.unwrap_or_else(|| volume.max(1.0) * 16.0));
        let players = self.players.load();
        let recipients = players.iter().filter(|player| {
            player.gameprofile.id != actor.gameprofile.id
                && player.position().squared_distance_to_vec(position) < range * range
        });
        let java = CSoundEffect::new(
            data_to_proto_sound(sound),
            category,
            position,
            volume,
            pitch,
            rng().random::<i64>(),
        );
        Self::broadcast_java_players(&java, recipients.clone());

        let name = match name.strip_prefix("minecraft:").unwrap_or(name) {
            "entity.generic.eat" => "random.eat",
            "entity.generic.drink" => "random.drink",
            "item.honey_bottle.drink" => "random.drink_honey",
            "item.spear_wood.use" => "item.wooden_spear.use",
            name => name,
        };
        let bedrock = CPlaySound::once(name, position, volume, pitch);
        Self::broadcast_bedrock_grouped(
            &bedrock,
            recipients.filter_map(|player| player.client.bedrock()),
        );
    }

    pub(crate) fn play_bedrock_named_sound(
        &self,
        name: &str,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        let range = f64::from(volume.max(1.0)) * 16.0;
        let players = self.players.load_full();
        let recipients = players.iter().filter_map(|player| {
            let client = player.client.bedrock()?;
            (player.position().squared_distance_to_vec(position) < range * range).then_some(client)
        });
        Self::broadcast_bedrock_grouped(
            &CPlaySound::once(name, position, volume, pitch),
            recipients,
        );
    }

    pub(crate) fn broadcast_bedrock_level_sound_if(
        &self,
        position: &Vector3<f64>,
        packet: &CLevelSoundEvent,
        sound_is_current: impl Fn() -> bool,
    ) {
        use pumpkin_protocol::Packet;
        use pumpkin_protocol::serial::PacketRead;

        let chunk_pos = BlockPos::floored_v(*position).chunk_position();
        let same_sound = |data: &bytes::Bytes| {
            let Some((id, fields)) = crate::net::bedrock::split_raw_packet(data) else {
                return false;
            };
            let mut fields = fields.as_ref();
            i32::from(id) == CLevelSoundEvent::PACKET_ID
                && String::read(&mut fields).is_ok_and(|sound| sound == packet.sound_event)
                && Vector3::<f32>::read(&mut fields).is_ok()
                && VarInt::read(&mut fields).is_ok()
                && String::read(&mut fields).is_ok()
                && bool::read(&mut fields).is_ok()
                && bool::read(&mut fields).is_ok()
                && i64::read(&mut fields).is_ok_and(|actor| actor == packet.actor_unique_id)
        };
        for player in self.players.load_full().iter() {
            let recipient_is_current = || {
                std::ptr::eq(player.world().as_ref(), self)
                    && is_within_chebyshev_distance(
                        chunk_pos,
                        player.get_entity().chunk_pos.load(),
                        1,
                    )
            };
            if !sound_is_current() {
                break;
            }
            if recipient_is_current()
                && let ClientPlatform::Bedrock(client) = player.client.as_ref()
                && let Ok(data) = client.serialize_packet(packet)
            {
                client.try_enqueue_packet_data_filtering(
                    data,
                    |_| (sound_is_current() && recipient_is_current()).then_some(()),
                    |extra| (!same_sound(&extra)).then_some(extra),
                );
            }
        }
    }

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
        let seed = rng().random::<i64>();
        let packet = CSoundEffect::new(
            data_to_proto_sound(sound),
            category,
            position,
            1.0,
            1.0,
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
        self.broadcast_bedrock_level_sound_if(position, &packet, || true);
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

        // Calculate the number of chunks the sound can be heard from based on its volume.
        let audible_chunks = f64::from(volume.max(1.0)).ceil() as i32;
        let chunk_pos = BlockPos::floored_v(*position).chunk_position();

        let players = self.players.load();
        let recipients = players.iter().filter(|p| {
            let center = p.get_entity().chunk_pos.load();
            // If the sound reaches their chunk, send it!
            is_within_chebyshev_distance(chunk_pos, center, audible_chunks)
        });

        Self::broadcast_java_players(&packet, recipients);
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

        let audible_chunks = f64::from(volume.max(1.0)).ceil() as i32;
        let chunk_pos = BlockPos::floored_v(*position).chunk_position();

        let players = self.players.load();
        let recipients = players.iter().filter(|p| {
            // Skip the expected player
            if p.gameprofile.id == player.gameprofile.id {
                return false;
            }

            let center = p.get_entity().chunk_pos.load();
            is_within_chebyshev_distance(chunk_pos, center, audible_chunks)
        });

        Self::broadcast_java_players(&packet, recipients);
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
