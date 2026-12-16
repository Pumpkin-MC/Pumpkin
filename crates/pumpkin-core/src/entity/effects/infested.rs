use uuid::Uuid;

use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::sound::Sound;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::effects::MobEffect;
use crate::entity::living::LivingEntity;
use crate::entity::r#type::from_type;

pub struct InfestedMobEffect;

impl MobEffect for InfestedMobEffect {
    fn on_mob_hurt(
        &self,
        living: &LivingEntity,
        _amplifier: u8,
        _damage_type: &DamageType,
        _damage_amount: f32,
    ) {
        if rand::random::<f32>() > Self::CHANCE_TO_SPAWN {
            return;
        }
        let count = rand::random_range(Self::MIN_SPAWNED..=Self::MAX_SPAWNED);
        let pos = living.entity.pos.load();
        let spawn_pos = Vector3::new(
            pos.x,
            pos.y + f64::from(living.entity.height()) / 2.0,
            pos.z,
        );
        for _ in 0..count {
            Self::spawn_silverfish(living, spawn_pos);
        }
    }
}

impl InfestedMobEffect {
    pub const CHANCE_TO_SPAWN: f32 = 0.1;
    pub const MIN_SPAWNED: u32 = 1;
    pub const MAX_SPAWNED: u32 = 2;
    /// Scale of the mob's look direction given to each silverfish.
    const LAUNCH_SPEED: f32 = 0.3;
    /// Extra vertical scale on top of `LAUNCH_SPEED`.
    const LAUNCH_VERTICAL_SCALE: f32 = 1.5;
    /// Largest yaw turn away from the look direction, either way.
    const MAX_LAUNCH_ANGLE: f32 = std::f32::consts::FRAC_PI_2;

    fn spawn_silverfish(living: &LivingEntity, spawn_pos: Vector3<f64>) {
        let world = living.entity.world.load();
        let look = living.entity.rotation();
        let vx = look.x * Self::LAUNCH_SPEED;
        let vy = look.y * Self::LAUNCH_SPEED * Self::LAUNCH_VERTICAL_SCALE;
        let vz = look.z * Self::LAUNCH_SPEED;
        // Vanilla `Vector3f.rotateY`
        let random_angle = rand::random_range(-Self::MAX_LAUNCH_ANGLE..Self::MAX_LAUNCH_ANGLE);
        let (sin_a, cos_a) = random_angle.sin_cos();
        let rx = vx * cos_a + vz * sin_a;
        let rz = -vx * sin_a + vz * cos_a;

        let silverfish = from_type(&EntityType::SILVERFISH, spawn_pos, &world, Uuid::new_v4());
        let entity = silverfish.get_entity();
        entity.set_pos(spawn_pos);
        entity.yaw.store(rand::random::<f32>() * 360.0);
        entity.pitch.store(0.0);
        entity
            .velocity
            .store(Vector3::new(f64::from(rx), f64::from(vy), f64::from(rz)));

        // A spawn a plugin cancels makes no sound either.
        if world.spawn_entity(silverfish.clone()) {
            silverfish.play_entity_sound(Sound::EntitySilverfishHurt, 1.0, 1.0);
        }
    }
}
