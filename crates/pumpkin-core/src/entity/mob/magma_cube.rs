use std::sync::Arc;

use pumpkin_data::{attributes::Attributes, sound::Sound};

use crate::entity::{
    Entity, EntityBase,
    custom_sound::CustomSound,
    mob::{
        Mob, MobEntity,
        cube_mob::{self, CubeMob, CubeMobData},
        slime::SlimeEntity,
        spawn::{EntitySpawnReason, SpawnGroupData},
    },
};
use crate::world::World;

pub struct MagmaCubeEntity {
    slime: SlimeEntity,
}

impl MagmaCubeEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let magma_cube = Arc::new(Self {
            slime: SlimeEntity::without_goals(entity),
        });
        cube_mob::register_hostile_cube_goals(&magma_cube);
        magma_cube
    }
}

impl CubeMob for MagmaCubeEntity {
    fn cube_data(&self) -> &CubeMobData {
        self.slime.cube_data()
    }

    fn get_jump_sound(&self) -> Sound {
        Sound::EntityMagmaCubeJump
    }

    fn get_squish_sound(&self) -> Sound {
        if self.is_tiny() {
            Sound::EntityMagmaCubeSquishSmall
        } else {
            Sound::EntityMagmaCubeSquish
        }
    }

    fn set_size(&self, size: i32, update_health: bool) {
        let actual_size = cube_mob::set_cube_mob_size(self, size, update_health);
        let living = &self.get_mob_entity().living_entity;
        living.set_attribute_base(&Attributes::ATTACK_DAMAGE, f64::from(actual_size));
        living.set_attribute_base(&Attributes::ARMOR, f64::from(actual_size * 3));
    }

    fn can_deal_damage(&self) -> bool {
        self.is_effective_ai()
    }

    fn get_attack_damage(&self) -> f32 {
        self.slime.get_attack_damage() + 2.0
    }
}

impl CustomSound for MagmaCubeEntity {
    fn death_sound(&self) -> Option<Sound> {
        let size = self.slime.get_size();
        Some(if size == 1 {
            Sound::EntityMagmaCubeDeathSmall
        } else {
            Sound::EntityMagmaCubeDeath
        })
    }
    fn hurt_sound(&self) -> Option<Sound> {
        let size = self.slime.get_size();
        Some(if size == 1 {
            Sound::EntityMagmaCubeHurtSmall
        } else {
            Sound::EntityMagmaCubeHurt
        })
    }
    fn sound_volume(&self) -> f32 {
        self.get_sound_volume()
    }
}

impl Mob for MagmaCubeEntity {
    fn get_light_level_dependent_magic_value(&self) -> f32 {
        1.0
    }

    fn is_monster_class(&self) -> bool {
        false
    }

    fn xp_reward(&self) -> u32 {
        self.slime.xp_reward()
    }

    fn get_mob_entity(&self) -> &MobEntity {
        self.slime.get_mob_entity()
    }

    fn mob_passenger_attachment_point(
        &self,
        passenger: &dyn crate::entity::EntityBase,
        index: usize,
    ) -> Option<pumpkin_util::math::vector3::Vector3<f64>> {
        self.slime.mob_passenger_attachment_point(passenger, index)
    }

    fn mob_metadata(&self) -> Option<crate::entity::mob::MobMetadata> {
        self.slime.mob_metadata()
    }

    fn as_cube_mob(&self) -> Option<&dyn CubeMob> {
        Some(self)
    }

    fn as_custom_sound(&self) -> Option<&dyn CustomSound> {
        Some(self)
    }

    fn get_max_look_pitch_change(&self) -> f32 {
        0.0
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        _reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        cube_mob::finalize_hostile_cube_spawn(self, world, group_data)
    }

    fn on_jump_from_ground(&self) {
        cube_mob::jump_from_ground(self);
    }

    fn post_tick(&self) {
        cube_mob::tick_cube_mob(self);
    }

    fn on_removed(&self) {
        cube_mob::split_on_removal(self);
    }

    fn mob_receives_player_touch(&self) -> bool {
        true
    }

    fn mob_player_collision(&self, player: &Arc<crate::entity::player::Player>) {
        cube_mob::player_touch(self, player.as_ref());
    }

    fn mob_push(&self, entity: &dyn EntityBase) {
        cube_mob::push(self, entity);
    }
}
