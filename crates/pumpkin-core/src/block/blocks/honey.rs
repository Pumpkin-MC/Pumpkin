use pumpkin_data::Block;
use pumpkin_data::entity::{EntityStatus, EntityType};
use pumpkin_data::sound::Sound;
use pumpkin_macros::pumpkin_block;
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

use crate::block::{BlockBehaviour, OnEntityCollisionArgs, OnLandedUponArgs, PathComputationType};
use crate::entity::EntityBase;
use crate::entity::player::advancement::trigger::AdvancementTrigger;
use crate::entity::vehicle::boat::BoatEntity;
use crate::entity::vehicle::minecart::is_minecart;

const SLIDE_STARTS_WHEN_VERTICAL_SPEED_IS_AT_LEAST: f64 = 0.13;
const MIN_FALL_SPEED_TO_BE_CONSIDERED_SLIDING: f64 = 0.08;
const THROTTLE_SLIDE_SPEED_TO: f64 = 0.05;
const SLIDE_ADVANCEMENT_CHECK_INTERVAL: i64 = 20;
/// Top of the `Block.column(14.0, 0.0, 15.0)` collision shape.
const SHAPE_TOP: f64 = 0.9375;
/// Half the width of the collision shape.
const SHAPE_HALF_WIDTH: f64 = 0.4375;
/// Vanilla `HoneyBlock` gravity and drag in `getOldDeltaY` / `getNewDeltaY`.
const GRAVITY: f64 = 0.08;
const DRAG: f64 = 0.98f32 as f64;
/// Vanilla rolls `nextInt(5) == 0` for each slide sound and particle event.
const SLIDE_EFFECT_CHANCE: u32 = 5;

#[pumpkin_block("minecraft:honey_block")]
pub struct HoneyBlock;

impl HoneyBlock {
    /// Vanilla `doesEntityDoHoneyBlockSlideEffects`.
    fn does_entity_do_honey_block_slide_effects(entity: &dyn EntityBase) -> bool {
        let entity_type = entity.get_entity().entity_type;
        entity.get_living_entity().is_some()
            || is_minecart(entity_type)
            || entity_type == &EntityType::TNT
            || (entity as &dyn std::any::Any).is::<BoatEntity>()
    }

    /// Vanilla `getOldDeltaY`: the vertical speed before this tick's gravity and drag.
    fn get_old_delta_y(delta_y: f64) -> f64 {
        delta_y / DRAG + GRAVITY
    }

    /// Vanilla `getNewDeltaY`.
    fn get_new_delta_y(delta_y: f64) -> f64 {
        (delta_y - GRAVITY) * DRAG
    }

    /// Vanilla `isSlidingDown`: falling past the side of the block, not standing on it.
    fn is_sliding_down(pos: &BlockPos, entity: &dyn EntityBase) -> bool {
        let base = entity.get_entity();
        if base.on_ground.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        let position = base.pos.load();
        if position.y > f64::from(pos.0.y) + SHAPE_TOP - 1.0e-7 {
            return false;
        }
        if Self::get_old_delta_y(base.velocity.load().y) >= -MIN_FALL_SPEED_TO_BE_CONSIDERED_SLIDING
        {
            return false;
        }
        let dx = (f64::from(pos.0.x) + 0.5 - position.x).abs();
        let dz = (f64::from(pos.0.z) + 0.5 - position.z).abs();
        let overlap_distance = SHAPE_HALF_WIDTH + f64::from(base.width() / 2.0);
        dx + 1.0e-7 > overlap_distance || dz + 1.0e-7 > overlap_distance
    }

    /// Vanilla `maybeDoSlideAchievement`.
    fn maybe_do_slide_achievement(entity: &dyn EntityBase) {
        if let Some(player) = entity.get_player()
            && player.world().get_world_age() % SLIDE_ADVANCEMENT_CHECK_INTERVAL == 0
        {
            player.trigger_advancement(AdvancementTrigger::SlideDownBlock {
                block_id: "minecraft:honey_block".to_string(),
            });
        }
    }

    /// Vanilla `doSlideMovement`.
    fn do_slide_movement(entity: &dyn EntityBase) {
        let base = entity.get_entity();
        let velocity = base.velocity.load();
        let old_delta_y = Self::get_old_delta_y(velocity.y);
        let new_delta_y = Self::get_new_delta_y(-THROTTLE_SLIDE_SPEED_TO);
        let new_velocity = if old_delta_y < -SLIDE_STARTS_WHEN_VERTICAL_SPEED_IS_AT_LEAST {
            let horizontal_reduction_factor = -THROTTLE_SLIDE_SPEED_TO / old_delta_y;
            Vector3::new(
                velocity.x * horizontal_reduction_factor,
                new_delta_y,
                velocity.z * horizontal_reduction_factor,
            )
        } else {
            Vector3::new(velocity.x, new_delta_y, velocity.z)
        };
        base.velocity.store(new_velocity);
        base.fall_distance.store(0.0);
    }

    /// Vanilla `maybeDoSlideEffects`.
    fn maybe_do_slide_effects(entity: &dyn EntityBase) {
        if !Self::does_entity_do_honey_block_slide_effects(entity) {
            return;
        }
        let mut rng = rand::rng();
        if rng.random_range(0..SLIDE_EFFECT_CHANCE) == 0 {
            entity.play_entity_sound(Sound::BlockHoneyBlockSlide, 1.0, 1.0);
        }
        if rng.random_range(0..SLIDE_EFFECT_CHANCE) == 0 {
            let base = entity.get_entity();
            // Bedrock has no honey slide actor event.
            base.world.load().send_entity_status(
                base,
                EntityStatus::HoneySlide,
                ActorEventID::None,
            );
        }
    }
}

impl BlockBehaviour for HoneyBlock {
    fn is_sticky(&self) -> bool {
        true
    }

    fn can_stick_to(&self, other: &Block) -> bool {
        other != &Block::SLIME_BLOCK
    }

    fn is_sticky_for_entities(&self) -> bool {
        true
    }

    fn on_landed_upon(&self, args: OnLandedUponArgs<'_>) {
        let entity = args.entity;
        entity.play_entity_sound(Sound::BlockHoneyBlockSlide, 1.0, 1.0);
        let base = entity.get_entity();
        // Bedrock has no honey jump actor event.
        args.world
            .send_entity_status(base, EntityStatus::HoneyJump, ActorEventID::None);
        if entity.cause_fall_damage(entity, args.fall_distance, 0.2) {
            let sound_type = args.block.default_state.get_sound_type();
            if let Some(fall_sound) = sound_type.fall_sound {
                entity.play_entity_sound(
                    fall_sound,
                    sound_type.volume * 0.5,
                    sound_type.pitch * 0.75,
                );
            }
        }
    }

    fn on_entity_collision(&self, args: OnEntityCollisionArgs<'_>) {
        if Self::is_sliding_down(args.position, args.entity) {
            Self::maybe_do_slide_achievement(args.entity);
            Self::do_slide_movement(args.entity);
            Self::maybe_do_slide_effects(args.entity);
        }
    }

    fn is_pathfindable(
        &self,
        _state: &pumpkin_data::BlockState,
        _computation_type: PathComputationType,
    ) -> bool {
        false
    }
}
