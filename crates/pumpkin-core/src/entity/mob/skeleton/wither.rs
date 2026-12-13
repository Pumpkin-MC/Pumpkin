use crate::plugin::api::events::entity::{AttributeCause, AttributeMobCause};
use crate::plugin::api::events::entity::{EffectCause, EffectMobCause};
use pumpkin_data::attributes::Attributes;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::tag::Taggable;
use std::sync::Arc;

use pumpkin_data::BlockState;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::potion::Effect;
use pumpkin_data::sound::Sound;
use pumpkin_util::math::position::BlockPos;

use crate::entity::{
    Entity, EntityBase,
    ai::behavior::hunting::Hunt,
    ai::pathfinder::node::PathType,
    ai::target_match::TargetMatch,
    mob::{
        Mob, MobEntity,
        skeleton::SkeletonEntityBase,
        spawn::{EntitySpawnReason, SpawnGroupData},
    },
    projectile::arrow::ArrowEntity,
};
use crate::world::World;

const WITHER_SKELETON_HUNTS: &[Hunt] = &[Hunt::new(3, TargetMatch::PIGLIN_LIKE, true)];
const LAVA_MALUS: f32 = 8.0;
/// Vanilla sets this in `finalizeSpawn` only, so loaded and converted mobs keep their saved base.
const SPAWN_ATTACK_DAMAGE: f64 = 4.0;

pub struct WitherSkeletonEntity {
    entity: Arc<SkeletonEntityBase>,
}

impl WitherSkeletonEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let entity = SkeletonEntityBase::with_hunts(entity, WITHER_SKELETON_HUNTS);
        entity
            .mob_entity
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_pathfinding_malus(PathType::Lava, LAVA_MALUS);
        let skeleton = Self { entity };
        Arc::new(skeleton)
    }
}

impl Mob for WitherSkeletonEntity {
    fn get_ambient_sound(&self) -> Option<Sound> {
        self.get_entity().entity_type.ambient_sound
    }

    fn mob_ride_tick(&self) {
        crate::entity::mob::copy_steered_vehicle_body_yaw(self);
    }

    fn can_use_non_melee_weapon(&self, stack: &ItemStack) -> bool {
        super::can_use_non_melee_weapon(stack)
    }

    fn can_hold_item(&self, stack: &ItemStack) -> bool {
        !stack
            .item
            .has_tag(&pumpkin_data::tag::Item::MINECRAFT_WITHER_SKELETON_DISLIKED_WEAPONS)
    }

    fn wants_to_pick_up(
        &self,
        stack: &ItemStack,
        _brain: Option<&crate::entity::ai::brain::BrainState>,
    ) -> bool {
        super::wants_to_pick_up(self, stack)
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityWitherSkeletonStep, 0.15, 1.0);
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.entity.mob_entity
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        _reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        let group_data = super::finalize_skeleton_spawn(self, world, group_data);
        self.entity.mob_entity.living_entity.set_attribute_base(
            &Attributes::ATTACK_DAMAGE,
            SPAWN_ATTACK_DAMAGE,
            AttributeCause::Mob(AttributeMobCause::Spawn),
        );
        group_data
    }

    fn on_attack(&self, target: &dyn EntityBase) {
        if let Some(living) = target.get_living_entity() {
            living.add_effect_with_source(
                Effect {
                    effect_type: &StatusEffect::WITHER,
                    duration: 200,
                    amplifier: 0,
                    ambient: false,
                    show_particles: true,
                    show_icon: true,
                    blend: false,
                },
                Some(self),
                EffectCause::Mob(EffectMobCause::Attack),
            );
        }
    }

    fn get_arrow(&self, arrow: ArrowEntity) -> ArrowEntity {
        // vanilla lights it for 100 seconds
        arrow.set_flame(true);
        arrow
    }
}
