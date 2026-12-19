use crate::plugin::api::events::entity::{AttributeCause, AttributeMobCause};
use std::sync::{Arc, atomic::Ordering};

use pumpkin_data::{attributes::Attributes, sound::Sound};
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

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
        living.set_attribute_base(
            &Attributes::ATTACK_DAMAGE,
            f64::from(actual_size),
            AttributeCause::Mob(AttributeMobCause::Behavior),
        );
        living.set_attribute_base(
            &Attributes::ARMOR,
            f64::from(size.wrapping_mul(3)),
            AttributeCause::Mob(AttributeMobCause::Behavior),
        );
    }

    fn can_deal_damage(&self) -> bool {
        self.is_effective_ai()
    }

    fn get_attack_damage(&self) -> f32 {
        self.slime.get_attack_damage() + 2.0
    }

    fn size_jump_boost_power(&self) -> f32 {
        self.get_size() as f32 * 0.1
    }

    fn get_jump_delay(&self) -> i32 {
        (self.get_random().random_range(0..20) + 10) * 4
    }

    fn squish_decay(&self) -> f32 {
        0.9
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
    ) -> Option<Vector3<f64>> {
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

    fn jump_in_liquid(&self, velocity: &mut Vector3<f64>, only_lava: bool) {
        if only_lava {
            velocity.y = f64::from(0.22 + self.get_size() as f32 * 0.05);
            self.get_entity()
                .velocity_dirty
                .store(true, Ordering::SeqCst);
        } else {
            velocity.y += self.fluid_jump_velocity();
        }
    }

    fn post_tick(&self) {
        cube_mob::tick_cube_mob(self);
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

#[cfg(test)]
mod tests {
    use pumpkin_data::entity::EntityType;

    use super::*;
    use crate::entity::ai::test_support::world;

    #[tokio::test]
    async fn jumps_grow_with_the_size() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cube = MagmaCubeEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::MAGMA_CUBE,
        ));
        cube.set_size(4, true);
        cube.get_entity().sprinting.store(true, Ordering::Relaxed);
        cube.get_mob_entity().living_entity.jump(cube.as_ref());
        let from_ground = cube.get_entity().velocity.load();
        let mut in_lava = Vector3::new(0.0, -1.0, 0.0);
        cube.jump_in_liquid(&mut in_lava, true);
        let mut in_water = Vector3::default();
        cube.jump_in_liquid(&mut in_water, false);
        let delays: Vec<_> = (0..200).map(|_| cube.get_jump_delay()).collect();
        world.level.shutdown().await;

        assert_eq!((from_ground.x, from_ground.z), (0.0, 0.0));
        assert!((from_ground.y - 0.82).abs() < 1.0e-6);
        assert!((in_lava.y - 0.42).abs() < 1.0e-6);
        assert!((in_water.y - 0.04).abs() < 1.0e-6);
        assert!(
            delays
                .iter()
                .all(|delay| (40..=116).contains(delay) && delay % 4 == 0)
        );
        Ok(())
    }
}
