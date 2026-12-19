use super::{AccessorExt, run_blocking};
use crate::LockIgnorePoison;
use crate::pumpkin::plugin::world::HostEntityWithStore;

use std::sync::Arc;
use wasmtime::component::{Accessor, HasSelf, Resource};

use pumpkin_core::entity::EntityBase;
use pumpkin_util::math::vector3::Vector3;

use crate::state::PluginHostState;
use crate::{
    events::to_wasm_position,
    pumpkin::plugin::{
        common::{EntityPose, NbtTree as WitNbtTree, Position},
        entity::Host,
        entity_types,
        text::TextComponent,
        uuid::Uuid,
        world::{
            BlockPos as WitBlockPos, BoundingBox as WitBoundingBox, Entity, HostEntity,
            LivingEntity as WitLivingEntity, Mob as WitMob,
            RayTraceBlockResult as WitRayTraceBlockResult,
            RayTraceEntityResult as WitRayTraceEntityResult, RaycastResult as WitRaycastResult,
            World,
        },
    },
    uuid::UuidExt,
    world::to_wasm_block_direction,
};
use pumpkin_data::entity::EntityPose as InternalEntityPose;

#[pumpkin_macros::owner_access]
impl Host for PluginHostState {}
#[pumpkin_macros::owner_access]
impl entity_types::Host for PluginHostState {}

const fn map_entity_pose(pose: InternalEntityPose) -> EntityPose {
    match pose {
        InternalEntityPose::Standing => EntityPose::Standing,
        InternalEntityPose::FallFlying => EntityPose::FallFlying,
        InternalEntityPose::Sleeping => EntityPose::Sleeping,
        InternalEntityPose::Swimming => EntityPose::Swimming,
        InternalEntityPose::SpinAttack => EntityPose::SpinAttack,
        InternalEntityPose::Crouching => EntityPose::Crouching,
        InternalEntityPose::LongJumping => EntityPose::LongJumping,
        InternalEntityPose::Dying => EntityPose::Dying,
        InternalEntityPose::Croaking => EntityPose::Croaking,
        InternalEntityPose::UsingTongue => EntityPose::UsingTongue,
        InternalEntityPose::Sitting => EntityPose::Sitting,
        InternalEntityPose::Roaring => EntityPose::Roaring,
        InternalEntityPose::Sniffing => EntityPose::Sniffing,
        InternalEntityPose::Emerging => EntityPose::Emerging,
        InternalEntityPose::Digging => EntityPose::Digging,
        InternalEntityPose::Sliding => EntityPose::Sliding,
        InternalEntityPose::Shooting => EntityPose::Shooting,
        InternalEntityPose::Inhaling => EntityPose::Inhaling,
    }
}

const fn from_wit_entity_pose(pose: EntityPose) -> InternalEntityPose {
    match pose {
        EntityPose::Standing => InternalEntityPose::Standing,
        EntityPose::FallFlying => InternalEntityPose::FallFlying,
        EntityPose::Sleeping => InternalEntityPose::Sleeping,
        EntityPose::Swimming => InternalEntityPose::Swimming,
        EntityPose::SpinAttack => InternalEntityPose::SpinAttack,
        EntityPose::Crouching => InternalEntityPose::Crouching,
        EntityPose::LongJumping => InternalEntityPose::LongJumping,
        EntityPose::Dying => InternalEntityPose::Dying,
        EntityPose::Croaking => InternalEntityPose::Croaking,
        EntityPose::UsingTongue => InternalEntityPose::UsingTongue,
        EntityPose::Sitting => InternalEntityPose::Sitting,
        EntityPose::Roaring => InternalEntityPose::Roaring,
        EntityPose::Sniffing => InternalEntityPose::Sniffing,
        EntityPose::Emerging => InternalEntityPose::Emerging,
        EntityPose::Digging => InternalEntityPose::Digging,
        EntityPose::Sliding => InternalEntityPose::Sliding,
        EntityPose::Shooting => InternalEntityPose::Shooting,
        EntityPose::Inhaling => InternalEntityPose::Inhaling,
    }
}

#[pumpkin_macros::owner_access]
impl HostEntity for PluginHostState {
    fn get_id(&mut self, entity: Resource<Entity>) -> wasmtime::Result<u32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().entity_id as u32)
    }

    fn get_uuid(&mut self, entity: Resource<Entity>) -> wasmtime::Result<Uuid> {
        let entity = self.get(&entity)?;
        Ok(Uuid::to_wit(&entity.get_entity().entity_uuid))
    }

    fn get_type(&mut self, entity: Resource<Entity>) -> wasmtime::Result<entity_types::EntityType> {
        let entity = self.get(&entity)?;
        let original_name = entity.get_entity().entity_type.resource_name;
        to_wit_entity_type(original_name)
    }

    fn get_position(&mut self, entity: Resource<Entity>) -> wasmtime::Result<Position> {
        let entity = self.get(&entity)?;
        Ok(to_wasm_position(entity.get_entity().pos.load()))
    }

    fn get_world(&mut self, entity: Resource<Entity>) -> wasmtime::Result<Resource<World>> {
        let entity = self.get(&entity)?;
        let world = entity.get_entity().world.load_full();
        self.add(world)
            .map_err(|_| wasmtime::Error::msg("failed to add world resource"))
    }

    fn get_yaw(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().yaw.load())
    }

    fn get_pitch(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().pitch.load())
    }

    fn get_head_yaw(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().head_yaw.load())
    }

    fn get_body_yaw(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        let base = entity.get_entity();
        // Like vanilla `getVisualRotationYInDegrees`: only living entities have a body rotation.
        Ok(if entity.get_living_entity().is_some() {
            base.body_yaw.load()
        } else {
            base.yaw.load()
        })
    }

    fn is_on_ground(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .on_ground
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn is_sneaking(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .sneaking
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn is_sprinting(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .sprinting
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn is_invisible(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .invisible
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn is_glowing(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .glowing
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_velocity(
        &mut self,
        entity: Resource<Entity>,
        velocity: Position,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity
            .get_entity()
            .velocity
            .store(pumpkin_util::math::vector3::Vector3::new(
                velocity.0, velocity.1, velocity.2,
            ));
        Ok(())
    }

    fn get_velocity(&mut self, entity: Resource<Entity>) -> wasmtime::Result<Position> {
        let entity = self.get(&entity)?;
        Ok(to_wasm_position(entity.get_entity().velocity.load()))
    }

    fn set_sneaking(&mut self, entity: Resource<Entity>, sneaking: bool) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_sneaking(sneaking);
        Ok(())
    }

    fn set_sprinting(&mut self, entity: Resource<Entity>, sprinting: bool) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_sprinting(sprinting);
        Ok(())
    }

    fn is_swimming(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .swimming
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_invisible(&mut self, entity: Resource<Entity>, invisible: bool) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_invisible(invisible);
        Ok(())
    }

    fn set_glowing(&mut self, entity: Resource<Entity>, glowing: bool) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_glowing(glowing);
        Ok(())
    }

    fn is_fall_flying(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .fall_flying
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_fall_flying(
        &mut self,
        entity: Resource<Entity>,
        fall_flying: bool,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_fall_flying(fall_flying);
        Ok(())
    }

    fn is_on_fire(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .fire_ticks
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0)
    }

    fn set_on_fire(&mut self, entity: Resource<Entity>, on_fire: bool) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_on_fire(on_fire);
        Ok(())
    }

    fn get_pose(&mut self, entity: Resource<Entity>) -> wasmtime::Result<EntityPose> {
        let entity = self.get(&entity)?;
        Ok(map_entity_pose(entity.get_entity().pose.load()))
    }

    fn get_name(&mut self, entity: Resource<Entity>) -> wasmtime::Result<Resource<TextComponent>> {
        let entity = self.get(&entity)?;
        let name = entity.get_name();
        self.add(name)
            .map_err(|_| wasmtime::Error::msg("failed to add text component resource"))
    }

    fn set_custom_name(
        &mut self,
        entity: Resource<Entity>,
        name: Resource<TextComponent>,
    ) -> wasmtime::Result<()> {
        let text = self.take(name)?;
        let entity_base = self.get(&entity)?;
        entity_base.set_custom_name(text);
        Ok(())
    }

    fn get_custom_name(
        &mut self,
        entity: Resource<Entity>,
    ) -> wasmtime::Result<Option<Resource<TextComponent>>> {
        let entity = self.get(&entity)?;
        let name = entity.get_entity().custom_name.load();
        if let Some(name) = name.as_ref() {
            Ok(Some(self.add(name.clone()).map_err(|_| {
                wasmtime::Error::msg("failed to add text component resource")
            })?))
        } else {
            Ok(None)
        }
    }

    fn set_custom_name_visible(
        &mut self,
        entity: Resource<Entity>,
        visible: bool,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_custom_name_visible(visible);
        Ok(())
    }

    fn is_custom_name_visible(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .custom_name_visible
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn is_invulnerable(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .invulnerable
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_invulnerable(
        &mut self,
        entity: Resource<Entity>,
        invulnerable: bool,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity
            .get_entity()
            .invulnerable
            .store(invulnerable, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn get_fire_ticks(&mut self, entity: Resource<Entity>) -> wasmtime::Result<i32> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .fire_ticks
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_fire_ticks(&mut self, entity: Resource<Entity>, ticks: i32) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity
            .get_entity()
            .fire_ticks
            .store(ticks, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn get_fall_distance(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().fall_distance.load() as f32)
    }

    fn set_fall_distance(
        &mut self,
        entity: Resource<Entity>,
        distance: f32,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().fall_distance.store(f64::from(distance));
        Ok(())
    }

    fn is_silent(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().is_silent())
    }

    fn set_silent(&mut self, entity: Resource<Entity>, silent: bool) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_silent(silent);
        Ok(())
    }

    fn has_gravity(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(!entity.get_entity().has_no_gravity())
    }

    fn set_has_gravity(&mut self, entity: Resource<Entity>, gravity: bool) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_has_no_gravity(!gravity);
        Ok(())
    }

    fn get_eye_height(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().entity_dimension.load().eye_height)
    }

    fn get_eye_position(&mut self, entity: Resource<Entity>) -> wasmtime::Result<Position> {
        let entity = self.get(&entity)?;
        Ok(to_wasm_position(entity.get_eye_pos()))
    }

    fn get_nearby_entities(
        &mut self,
        entity: Resource<Entity>,
        x: f64,
        y: f64,
        z: f64,
    ) -> wasmtime::Result<Vec<Resource<Entity>>> {
        let entity = self.get(&entity)?.clone();
        let pos = entity.get_entity().pos.load();
        let box_range = pumpkin_util::math::boundingbox::BoundingBox::new(
            Vector3::new(pos.x - x, pos.y - y, pos.z - z),
            Vector3::new(pos.x + x, pos.y + y, pos.z + z),
        );
        let world = entity.get_entity().world.load_full();
        crate::world::check_area(
            &world,
            pumpkin_util::math::position::BlockPos::floored_v(box_range.min),
            pumpkin_util::math::position::BlockPos::floored_v(box_range.max),
        )?;
        // Players are kept in their own list, outside the entity query.
        let mut added = std::collections::HashSet::from([entity.get_entity().entity_id]);

        let mut result = Vec::new();
        for e in world.get_entities_at_box(&box_range) {
            if added.insert(e.get_entity().entity_id) {
                result.push(
                    self.add(e)
                        .map_err(|_| wasmtime::Error::msg("failed to add entity resource"))?,
                );
            }
        }
        for player in world.get_players_at_box(&box_range) {
            let player: Arc<dyn pumpkin_core::entity::EntityBase> = player;
            if added.insert(player.get_entity().entity_id) {
                result.push(
                    self.add(player)
                        .map_err(|_| wasmtime::Error::msg("failed to add entity resource"))?,
                );
            }
        }
        Ok(result)
    }

    fn get_vehicle(
        &mut self,
        entity: Resource<Entity>,
    ) -> wasmtime::Result<Option<Resource<Entity>>> {
        let entity = self.get(&entity)?.clone();
        if let Some(v) = entity.get_entity().get_vehicle() {
            Ok(Some(self.add(v).map_err(|_| {
                wasmtime::Error::msg("failed to add entity resource")
            })?))
        } else {
            Ok(None)
        }
    }

    fn get_passengers(
        &mut self,
        entity: Resource<Entity>,
    ) -> wasmtime::Result<Vec<Resource<Entity>>> {
        let entity = self.get(&entity)?.clone();
        let passengers = entity.get_entity().passengers.lock_ignore_poison();
        let mut result = Vec::new();
        for p in passengers.iter() {
            result.push(
                self.add(Arc::clone(p))
                    .map_err(|_| wasmtime::Error::msg("failed to add entity resource"))?,
            );
        }
        Ok(result)
    }

    fn get_bounding_box(&mut self, entity: Resource<Entity>) -> wasmtime::Result<WitBoundingBox> {
        let entity = self.get(&entity)?;
        let bb = entity.get_entity().bounding_box.load();
        Ok(WitBoundingBox {
            min: to_wasm_position(bb.min),
            max: to_wasm_position(bb.max),
        })
    }

    fn is_in_water(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .touching_water
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn is_in_lava(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .touching_lava
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn is_in_water_or_rain(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().is_in_water_or_rain())
    }

    #[owner_unchecked]
    fn is_valid(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get_unchecked(&entity)?;
        Ok(entity.get_entity().is_alive()
            && entity
                .get_living_entity()
                .is_none_or(|l| !l.dead.load(std::sync::atomic::Ordering::Relaxed)))
    }

    #[owner_unchecked]
    fn is_dead(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get_unchecked(&entity)?;
        Ok(entity.get_entity().is_removed()
            || entity
                .get_living_entity()
                .is_some_and(|l| l.dead.load(std::sync::atomic::Ordering::Relaxed)))
    }

    fn get_freeze_ticks(&mut self, entity: Resource<Entity>) -> wasmtime::Result<i32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().get_frozen_ticks())
    }

    fn set_freeze_ticks(&mut self, entity: Resource<Entity>, ticks: i32) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_frozen_ticks(ticks);
        Ok(())
    }

    fn get_max_freeze_ticks(&mut self, _entity: Resource<Entity>) -> wasmtime::Result<i32> {
        Ok(pumpkin_core::entity::Entity::MAX_FROZEN_TICKS)
    }

    fn is_frozen(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(
            entity.get_entity().get_frozen_ticks()
                >= pumpkin_core::entity::Entity::MAX_FROZEN_TICKS,
        )
    }

    fn add_scoreboard_tag(
        &mut self,
        entity: Resource<Entity>,
        tag: String,
    ) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().add_scoreboard_tag(&tag))
    }

    fn remove_scoreboard_tag(
        &mut self,
        entity: Resource<Entity>,
        tag: String,
    ) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().remove_scoreboard_tag(&tag))
    }

    fn get_scoreboard_tags(&mut self, entity: Resource<Entity>) -> wasmtime::Result<Vec<String>> {
        let entity = self.get(&entity)?;
        let tags = entity.get_entity().scoreboard_tags.lock_ignore_poison();
        Ok(tags.iter().cloned().collect())
    }

    fn has_scoreboard_tag(
        &mut self,
        entity: Resource<Entity>,
        tag: String,
    ) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        let tags = entity.get_entity().scoreboard_tags.lock_ignore_poison();
        Ok(tags.contains(&tag))
    }

    fn get_ticks_lived(&mut self, entity: Resource<Entity>) -> wasmtime::Result<i32> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .tick_count
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_ticks_lived(&mut self, entity: Resource<Entity>, ticks: i32) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity
            .get_entity()
            .tick_count
            .store(ticks, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn get_width(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().entity_dimension.load().width)
    }

    fn get_height(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().entity_dimension.load().height)
    }

    fn set_rotation(
        &mut self,
        entity: Resource<Entity>,
        yaw: f32,
        pitch: f32,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_rotation(yaw, pitch);
        Ok(())
    }

    fn has_visual_fire(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .has_visual_fire
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_visual_fire(
        &mut self,
        entity: Resource<Entity>,
        visual_fire: bool,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_on_fire(visual_fire);
        Ok(())
    }

    fn get_portal_cooldown(&mut self, entity: Resource<Entity>) -> wasmtime::Result<u32> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .portal_cooldown
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_portal_cooldown(
        &mut self,
        entity: Resource<Entity>,
        cooldown: u32,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity
            .get_entity()
            .portal_cooldown
            .store(cooldown, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn get_remaining_air(&mut self, entity: Resource<Entity>) -> wasmtime::Result<i32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_player().map_or(0, |player| {
            player
                .breath_manager
                .air_supply
                .load(std::sync::atomic::Ordering::Relaxed)
        }))
    }

    fn set_remaining_air(&mut self, entity: Resource<Entity>, air: i32) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        if let Some(player) = entity.get_player() {
            player
                .breath_manager
                .air_supply
                .store(air, std::sync::atomic::Ordering::Relaxed);
            player.breath_manager.send_air_supply(player);
        }
        Ok(())
    }

    fn get_max_air(&mut self, _entity: Resource<Entity>) -> wasmtime::Result<i32> {
        Ok(pumpkin_core::entity::breath::MAX_AIR)
    }

    fn remove(&mut self, entity: Resource<Entity>) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().remove();
        Ok(())
    }

    fn raycast(
        &mut self,
        entity: Resource<Entity>,
        max_distance: f64,
        fluid_handling: bool,
    ) -> wasmtime::Result<Option<WitRaycastResult>> {
        let entity = self.get(&entity)?;
        let start = entity.get_eye_pos();
        let direction = entity.get_looking_vector();
        let end = start + direction * max_distance;
        let world = entity.get_entity().world.load_full();

        crate::world::check_trace(&world, start, end)?;
        let hit = world.ray_trace_block(start, end, fluid_handling);

        Ok(hit.map(|(pos, face, _)| WitRaycastResult {
            pos: WitBlockPos {
                x: pos.0.x,
                y: pos.0.y,
                z: pos.0.z,
            },
            face: to_wasm_block_direction(face),
        }))
    }

    fn ray_trace_block(
        &mut self,
        entity: Resource<Entity>,
        max_distance: f64,
        include_fluids: bool,
    ) -> wasmtime::Result<Option<WitRayTraceBlockResult>> {
        let entity = self.get(&entity)?;
        let start = entity.get_eye_pos();
        let direction = entity.get_looking_vector();
        let end = start + direction * max_distance;
        let world = entity.get_entity().world.load_full();

        crate::world::check_trace(&world, start, end)?;
        let hit = world.ray_trace_block(start, end, include_fluids);

        Ok(hit.map(|(pos, face, hit_pos)| WitRayTraceBlockResult {
            pos: WitBlockPos {
                x: pos.0.x,
                y: pos.0.y,
                z: pos.0.z,
            },
            face: to_wasm_block_direction(face),
            hit_pos: to_wasm_position(hit_pos),
        }))
    }

    fn ray_trace_entity(
        &mut self,
        entity: Resource<Entity>,
        max_distance: f64,
    ) -> wasmtime::Result<Option<WitRayTraceEntityResult>> {
        let entity_base = self.get(&entity)?;
        let start = entity_base.get_eye_pos();
        let direction = entity_base.get_looking_vector();
        let end = start + direction * max_distance;
        let world = entity_base.get_entity().world.load_full();
        let self_id = entity_base.get_entity().entity_id;

        crate::world::check_trace(&world, start, end)?;
        let hits = world.ray_trace_entities(start, end);
        for (hit_entity, hit_pos, distance) in hits {
            if hit_entity.get_entity().entity_id != self_id {
                let entity_res = self
                    .add(hit_entity)
                    .map_err(|_| wasmtime::Error::msg("failed to add entity resource"))?;
                return Ok(Some(WitRayTraceEntityResult {
                    entity: entity_res,
                    hit_pos: to_wasm_position(hit_pos),
                    distance,
                }));
            }
        }

        Ok(None)
    }

    fn get_target_entity(
        &mut self,
        entity: Resource<Entity>,
        max_distance: f64,
    ) -> wasmtime::Result<Option<Resource<Entity>>> {
        let res = self.ray_trace_entity(entity, max_distance)?;
        Ok(res.map(|r| r.entity))
    }

    fn set_custom_data(
        &mut self,
        this: Resource<Entity>,
        namespace: String,
        key: String,
        value: WitNbtTree,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&this)?;
        let base_entity = entity.get_entity();
        let tag = super::common::from_wit_nbt_tree(&value).map_err(wasmtime::Error::msg)?;
        base_entity.set_custom_data(&namespace, &key, tag);
        Ok(())
    }

    fn get_custom_data(
        &mut self,
        this: Resource<Entity>,
        namespace: String,
        key: String,
    ) -> wasmtime::Result<Option<WitNbtTree>> {
        let entity = self.get(&this)?;
        let base_entity = entity.get_entity();
        let tag = base_entity.get_custom_data(&namespace, &key);
        Ok(tag.map(super::common::to_wit_nbt_tree))
    }

    fn remove_custom_data(
        &mut self,
        this: Resource<Entity>,
        namespace: String,
        key: String,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&this)?;
        let base_entity = entity.get_entity();
        base_entity.remove_custom_data(&namespace, &key);
        Ok(())
    }

    fn has_custom_data(
        &mut self,
        this: Resource<Entity>,
        namespace: String,
        key: String,
    ) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?;
        let base_entity = entity.get_entity();
        Ok(base_entity.has_custom_data(&namespace, &key))
    }

    fn as_living(
        &mut self,
        this: Resource<Entity>,
    ) -> wasmtime::Result<Option<Resource<WitLivingEntity>>> {
        let entity = self.get(&this)?.clone();
        if entity.get_living_entity().is_some() {
            Ok(Some(self.add(entity)?))
        } else {
            Ok(None)
        }
    }

    fn as_mob(&mut self, this: Resource<Entity>) -> wasmtime::Result<Option<Resource<WitMob>>> {
        let entity = self.get(&this)?.clone();
        if entity.get_mob().is_some() {
            Ok(Some(self.add(entity)?))
        } else {
            Ok(None)
        }
    }

    fn is_living(&mut self, this: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?;
        Ok(entity.get_living_entity().is_some())
    }

    fn is_mob(&mut self, this: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?;
        Ok(entity.get_mob().is_some())
    }

    fn get_item_stack(
        &mut self,
        this: Resource<Entity>,
    ) -> wasmtime::Result<Option<Resource<crate::pumpkin::plugin::item_stack::ItemStack>>> {
        let entity = self.get(&this)?;
        let Some(item_entity) = entity.get_item_entity() else {
            return Ok(None);
        };
        let stack = item_entity.get_item_stack().lock_ignore_poison().clone();
        if stack.is_empty() {
            Ok(None)
        } else {
            Ok(Some(self.add(Arc::new(tokio::sync::Mutex::new(stack)))?))
        }
    }

    fn get_pickup_delay(&mut self, this: Resource<Entity>) -> wasmtime::Result<Option<u32>> {
        let entity = self.get(&this)?;
        Ok(entity
            .get_item_entity()
            .map(|item_entity| u32::from(item_entity.get_pickup_delay())))
    }

    fn set_pickup_delay(&mut self, this: Resource<Entity>, ticks: u8) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?;
        Ok(entity.get_item_entity().is_some_and(|item_entity| {
            item_entity.set_pickup_delay(ticks);
            true
        }))
    }

    fn clear_custom_name(&mut self, entity: Resource<Entity>) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().clear_custom_name();
        Ok(())
    }

    fn drop(&mut self, rep: Resource<Entity>) -> wasmtime::Result<()> {
        self.drop(rep)
    }
}

async fn teleport_entity(
    accessor: &Accessor<PluginHostState, HasSelf<PluginHostState>>,
    entity: Resource<Entity>,
    pos: Position,
    yaw: Option<f32>,
    pitch: Option<f32>,
    world: Resource<World>,
) -> wasmtime::Result<()> {
    let (entity, world) = accessor.with(|mut host| -> wasmtime::Result<_> {
        let state = host.get();
        let world = state.take(world)?;
        let entity = state.get(&entity)?.clone();
        Ok((entity, world))
    })?;
    if entity.get_player().is_none() && !Arc::ptr_eq(&entity.get_entity().world.load(), &world) {
        return Err(wasmtime::Error::msg(
            "Cross-world teleport is not supported for non-player entities",
        ));
    }
    let pos = Vector3::new(pos.0, pos.1, pos.2);
    if !pos.is_finite() {
        return Err(wasmtime::Error::msg("Teleport position must be finite"));
    }
    run_blocking(accessor, move || {
        world.request_plugin_teleport(entity, pos, yaw, pitch)
    })
    .await??;
    Ok(())
}

fn can_access_mount_entity(entity: &Arc<dyn EntityBase>) -> bool {
    if let Err(error) = crate::ownership::ResourceOwner::entity(entity).validate() {
        tracing::warn!(
            "Ignoring a Wasm mount change because the task cannot access entity {}: {error}",
            entity.get_entity().entity_id
        );
        return false;
    }
    true
}

// The guest only supplies the new vehicle. Mounting can also dismount the rider
// from its previous vehicle and grant advancements to other passengers.
fn can_change_vehicle(
    passenger: &dyn EntityBase,
    previous: Option<&Arc<dyn EntityBase>>,
    vehicle: Option<&Arc<dyn EntityBase>>,
) -> bool {
    if previous.is_some_and(|entity| !can_access_mount_entity(entity)) {
        return false;
    }
    let Some(vehicle) = vehicle else {
        return true;
    };
    // A baby piglin may ride another passenger on top of the requested hoglin.
    let target = passenger.get_mob().map_or_else(
        || Arc::clone(vehicle),
        |mob| mob.resolve_ride_target(Arc::clone(vehicle)),
    );
    if !Arc::ptr_eq(vehicle, &target) && !can_access_mount_entity(&target) {
        return false;
    }
    let passengers = target.get_entity().passengers.lock_ignore_poison().clone();
    passengers.iter().all(can_access_mount_entity)
}

fn add_passenger(vehicle: &Arc<dyn EntityBase>, passenger: Arc<dyn EntityBase>, regional: bool) {
    if regional {
        let previous = passenger.get_entity().get_vehicle();
        if !can_change_vehicle(passenger.as_ref(), previous.as_ref(), Some(vehicle)) {
            return;
        }
    }
    vehicle
        .get_entity()
        .add_passenger(Arc::clone(vehicle), passenger);
}

pub(crate) fn set_vehicle(
    passenger: Arc<dyn EntityBase>,
    vehicle: Option<&Arc<dyn EntityBase>>,
    regional: bool,
) {
    if let Some(previous) = passenger.get_entity().get_vehicle() {
        if regional && !can_change_vehicle(passenger.as_ref(), Some(&previous), vehicle) {
            return;
        }
        previous
            .get_entity()
            .remove_passenger(passenger.get_entity().entity_id);
    }
    if let Some(vehicle) = vehicle {
        // Dismount listeners can change the rider or the destination's passengers.
        add_passenger(vehicle, passenger, regional);
    }
}

pub(crate) fn eject_passengers(vehicle: &dyn EntityBase, regional: bool) {
    let passengers = vehicle.get_entity().passengers.lock_ignore_poison().clone();
    // Check the whole list before ejecting anyone.
    if regional && !passengers.iter().all(can_access_mount_entity) {
        return;
    }
    for passenger in passengers {
        vehicle
            .get_entity()
            .remove_passenger(passenger.get_entity().entity_id);
    }
}

#[pumpkin_macros::owner_access]
impl HostEntityWithStore<PluginHostState> for HasSelf<PluginHostState> {
    async fn teleport(
        accessor: &Accessor<PluginHostState, Self>,
        entity: Resource<Entity>,
        pos: Position,
        world: Resource<World>,
    ) -> wasmtime::Result<()> {
        teleport_entity(accessor, entity, pos, None, None, world).await
    }

    async fn teleport_with_rotation(
        accessor: &Accessor<PluginHostState, Self>,
        entity: Resource<Entity>,
        pos: Position,
        yaw: f32,
        pitch: f32,
        world: Resource<World>,
    ) -> wasmtime::Result<()> {
        teleport_entity(accessor, entity, pos, Some(yaw), Some(pitch), world).await
    }

    async fn set_pose(
        accessor: &Accessor<PluginHostState, Self>,
        entity: Resource<Entity>,
        pose: EntityPose,
    ) -> wasmtime::Result<()> {
        let entity = accessor.get_res(&entity)?;
        let pose = from_wit_entity_pose(pose);
        run_blocking(accessor, move || {
            entity.get_entity().set_pose(pose);
        })
        .await
    }

    async fn set_swimming(
        accessor: &Accessor<PluginHostState, Self>,
        entity: Resource<Entity>,
        swimming: bool,
    ) -> wasmtime::Result<()> {
        let entity = accessor.get_res(&entity)?;
        run_blocking(accessor, move || {
            entity.get_entity().set_swimming(swimming);
        })
        .await
    }

    async fn set_vehicle(
        accessor: &Accessor<PluginHostState, Self>,
        entity: Resource<Entity>,
        vehicle: Option<Resource<Entity>>,
    ) -> wasmtime::Result<()> {
        let (entity, vehicle, regional) = accessor.with(|mut host| -> wasmtime::Result<_> {
            let state = host.get();
            let entity = state.get(&entity)?.clone();
            let vehicle = vehicle.map(|vehicle| state.take(vehicle)).transpose()?;
            Ok((entity, vehicle, state.regional()))
        })?;
        run_blocking(accessor, move || {
            set_vehicle(entity, vehicle.as_ref(), regional);
        })
        .await
    }

    async fn add_passenger(
        accessor: &Accessor<PluginHostState, Self>,
        entity: Resource<Entity>,
        passenger: Resource<Entity>,
    ) -> wasmtime::Result<()> {
        let (entity, passenger, regional) = accessor.with(|mut host| -> wasmtime::Result<_> {
            let state = host.get();
            Ok((
                state.get(&entity)?.clone(),
                state.take(passenger)?,
                state.regional(),
            ))
        })?;
        run_blocking(accessor, move || {
            add_passenger(&entity, passenger, regional);
        })
        .await
    }

    async fn remove_passenger(
        accessor: &Accessor<PluginHostState, Self>,
        entity: Resource<Entity>,
        passenger: Resource<Entity>,
    ) -> wasmtime::Result<()> {
        let (entity, passenger_id) = accessor.with(|mut host| -> wasmtime::Result<_> {
            let state = host.get();
            let entity = state.get(&entity)?.clone();
            let passenger = state.take(passenger)?;
            Ok((entity, passenger.get_entity().entity_id))
        })?;
        run_blocking(accessor, move || {
            entity.get_entity().remove_passenger(passenger_id);
        })
        .await
    }

    async fn eject_passengers(
        accessor: &Accessor<PluginHostState, Self>,
        entity: Resource<Entity>,
    ) -> wasmtime::Result<()> {
        let (entity, regional) = accessor.with(|mut host| -> wasmtime::Result<_> {
            let state = host.get();
            Ok((state.get(&entity)?.clone(), state.regional()))
        })?;
        run_blocking(accessor, move || {
            eject_passengers(entity.as_ref(), regional);
        })
        .await
    }

    async fn set_item_stack(
        accessor: &Accessor<PluginHostState, Self>,
        this: Resource<Entity>,
        item: Resource<crate::pumpkin::plugin::item_stack::ItemStack>,
    ) -> wasmtime::Result<bool> {
        let stack = accessor.take_res(item)?.lock().await.clone();
        let entity = accessor.get_res(&this)?;
        let Some(item_entity) = entity.get_item_entity() else {
            return Ok(false);
        };
        *item_entity.get_item_stack().lock_ignore_poison() = stack;
        entity.init_data_tracker();
        Ok(true)
    }
}

pub(crate) fn to_wit_entity_type(name: &str) -> wasmtime::Result<entity_types::EntityType> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    let index = pumpkin_data::entity::EntityType::ALL
        .binary_search_by_key(&name, |e| e.resource_name)
        .map_err(|_| wasmtime::Error::msg(format!("Unknown entity type: {name}")))?;

    // SAFETY: The WIT enum is generated with variants matching EntityType::ALL in alphabetical order.
    Ok(unsafe { std::mem::transmute::<u8, entity_types::EntityType>(index as u8) })
}

pub(crate) fn from_wit_entity_type(
    entity_type: entity_types::EntityType,
) -> wasmtime::Result<&'static pumpkin_data::entity::EntityType> {
    let index = entity_type as usize;
    pumpkin_data::entity::EntityType::ALL
        .get(index)
        .copied()
        .ok_or_else(|| wasmtime::Error::msg(format!("Invalid entity type index: {index}")))
}
