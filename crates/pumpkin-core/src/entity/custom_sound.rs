use crate::entity::mob::Mob;
use pumpkin_data::damage::DamageType;
use pumpkin_data::sound::{Sound, SoundCategory};

pub trait CustomSound: Mob {
    fn death_sound(&self) -> Option<Sound>;
    fn hurt_sound(&self) -> Option<Sound>;

    fn hurt_sound_for_damage(&self, _damage_type: DamageType) -> Option<Sound> {
        self.hurt_sound()
    }

    fn sound_volume(&self) -> f32 {
        1.0
    }

    fn sound_category(&self) -> SoundCategory {
        self.sound_source()
    }

    fn voice_pitch(&self) -> f32 {
        self.get_mob_entity().living_entity.get_pitch()
    }
}
