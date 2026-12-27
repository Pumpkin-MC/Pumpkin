use std::sync::Arc;

use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_util::math::float_provider::FloatProvider;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::{RandomGenerator, get_seed, xoroshiro128::Xoroshiro};

use super::EnchantmentEntityEffectExt;
use crate::entity::Entity;
use crate::entity::player::Player;
use crate::world::World;

#[derive(Clone, Debug, PartialEq)]
pub struct PlaySound {
    pub sounds: &'static [&'static str],
    pub volume: FloatProvider,
    pub pitch: FloatProvider,
}

impl PlaySound {
    #[must_use]
    pub const fn new(
        sounds: &'static [&'static str],
        volume: FloatProvider,
        pitch: FloatProvider,
    ) -> Self {
        Self {
            sounds,
            volume,
            pitch,
        }
    }
}

impl EnchantmentEntityEffectExt for PlaySound {
    fn apply(
        &self,
        world: &Arc<World>,
        enchantment_level: i32,
        _owner: Option<&Arc<Player>>,
        entity: Option<&Entity>,
        position: Vector3<f64>,
    ) {
        if entity.is_some_and(Entity::is_silent) {
            return;
        }
        let index = usize::try_from(enchantment_level.saturating_sub(1))
            .unwrap_or(0)
            .min(self.sounds.len().saturating_sub(1));
        let Some(name) = self.sounds.get(index) else {
            return;
        };
        if let Some(snd) = Sound::from_name(name.strip_prefix("minecraft:").unwrap_or(name)) {
            let category = entity.map_or(SoundCategory::Neutral, |e| {
                world
                    .get_entity_by_id(e.entity_id)
                    .map_or(e.entity_type.sound_source, |base| base.sound_source())
            });
            let mut random = RandomGenerator::Xoroshiro(Xoroshiro::from_seed(get_seed()));
            let volume = self.volume.get(&mut random);
            let pitch = self.pitch.get(&mut random);
            world.play_sound_fine(snd, category, &position, volume, pitch);
        }
    }
}
