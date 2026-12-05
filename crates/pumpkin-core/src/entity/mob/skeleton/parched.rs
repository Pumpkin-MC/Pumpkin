use pumpkin_data::BlockState;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_util::math::position::BlockPos;
use std::sync::Arc;

use crate::entity::{
    Entity, EntityBase,
    mob::{
        Mob, MobEntity,
        skeleton::SkeletonEntityBase,
        spawn::{EntitySpawnReason, SpawnGroupData},
    },
    projectile::arrow::ArrowEntity,
};
use crate::world::World;

pub struct ParchedSkeletonEntity {
    entity: Arc<SkeletonEntityBase>,
}

impl ParchedSkeletonEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let entity = SkeletonEntityBase::with_increased_attack_interval(entity);
        let parched = Self { entity };
        Arc::new(parched)
    }
}

impl Mob for ParchedSkeletonEntity {
    fn get_ambient_sound(&self) -> Option<Sound> {
        self.get_entity().entity_type.ambient_sound
    }

    fn mob_ride_tick(&self) {
        crate::entity::mob::copy_steered_vehicle_body_yaw(self);
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        _reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        super::finalize_skeleton_spawn(self, world, group_data)
    }

    fn get_walk_target_value(&self, pos: &BlockPos) -> f32 {
        crate::entity::mob::monster_walk_target_value(self, pos)
    }

    fn can_use_non_melee_weapon(&self, stack: &ItemStack) -> bool {
        super::can_use_non_melee_weapon(stack)
    }

    fn get_preferred_weapon_type(&self) -> Option<&'static pumpkin_data::tag::Tag> {
        Some(&pumpkin_data::tag::Item::MINECRAFT_SKELETON_PREFERRED_WEAPONS)
    }

    fn wants_to_pick_up(&self, stack: &ItemStack) -> bool {
        super::wants_to_pick_up(self, stack)
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityParchedStep, 0.15, 1.0);
    }

    fn get_arrow(&self, arrow: ArrowEntity) -> ArrowEntity {
        // Vanilla `Parched.getArrow`; parched itself is immune, see `can_be_affected`.
        super::arrow_with_effect(arrow, &StatusEffect::WEAKNESS, 600)
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.entity.mob_entity
    }
}
