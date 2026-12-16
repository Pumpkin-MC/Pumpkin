use std::sync::Arc;

use pumpkin_data::HorizontalFacingExt;
use pumpkin_data::block_properties::WhiteBedLikeProperties;
use pumpkin_data::entity::{EntityPose, EntityType};
use pumpkin_data::tag::{Block as BlockTag, Taggable};
use pumpkin_data::tracked_data;
use pumpkin_data::{Block, BlockState, BlockStateId};
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::math::wrap_degrees;

use crate::block::blocks::bed::BedBlock;
use crate::entity::EntityBase;
use crate::entity::ai::brain::memory::types;
use crate::world::World;

use super::VillagerEntity;

const ADJUST_HEIGHT: f64 = 0.125;
const STAND_UP_HEIGHT: f64 = 0.1;

impl VillagerEntity {
    #[must_use]
    pub fn is_sleeping(&self) -> bool {
        self.sleeping_pos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    pub fn start_sleeping(&self, bed_pos: BlockPos) -> bool {
        let world = self.get_entity().world.load();
        let (block, state) = world.get_block_and_state(&bed_pos);
        let Some(lying) = lying_pos(bed_pos, block, state) else {
            return false;
        };
        self.get_entity().set_pos(lying);
        BedBlock::set_occupied(true, &world, block, &bed_pos, state.id);
        self.get_entity().set_pose(EntityPose::Sleeping);
        self.get_entity()
            .set_synced_data(tracked_data::villager::SLEEPING_POS_ID, Some(bed_pos));
        self.get_entity().set_velocity(Vector3::default());
        *self
            .sleeping_pos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(bed_pos);
        true
    }

    pub fn stop_sleeping(&self) {
        let world = self.get_entity().world.load();
        let bed_pos = self
            .sleeping_pos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(bed_pos) = bed_pos
            && let Some(state_id) = world.get_block_state_id_if_loaded(&bed_pos)
        {
            let block = Block::from_state_id(state_id);
            if block.has_tag(&BlockTag::MINECRAFT_BEDS) {
                self.release_bed(&world, block, &bed_pos, state_id);

                let facing = WhiteBedLikeProperties::from_state_id(state_id)
                    .facing
                    .to_block_direction();
                let stand_up = BedBlock::find_stand_up_position(
                    self.get_entity().entity_type,
                    &world,
                    &bed_pos,
                    facing,
                    self.get_entity().yaw.load(),
                )
                .unwrap_or_else(|| bed_pos.up().to_f64().add_raw(0.0, STAND_UP_HEIGHT, 0.0));
                let look_direction = bed_pos.to_f64().sub(&stand_up).normalize();
                let yaw = wrap_degrees(
                    look_direction.z.atan2(look_direction.x).to_degrees() as f32 - 90.0,
                );
                self.get_entity().set_pos(stand_up);
                self.get_entity().set_rotation(yaw, 0.0);
            }
        }

        let position = self.get_entity().pos.load();
        self.get_entity().set_pose(EntityPose::Standing);
        self.get_entity().set_pos(position);
        self.get_entity()
            .set_synced_data(tracked_data::villager::SLEEPING_POS_ID, None::<BlockPos>);
    }

    /// Applies `sleeping_pos` from NBT: a saved villager loading, or a `/data` edit on a live one.
    pub(super) fn restore_sleeping_pos(&self, bed_pos: BlockPos) {
        let previous = self
            .sleeping_pos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replace(bed_pos);
        if previous == Some(bed_pos) {
            return;
        }
        let world = self.get_entity().world.load();
        // A `/data merge` that moves a sleeper to another bed frees the one it leaves.
        if let Some(previous) = previous
            && let Some(state_id) = world.get_block_state_id_if_loaded(&previous)
        {
            let block = Block::from_state_id(state_id);
            if block.has_tag(&BlockTag::MINECRAFT_BEDS) {
                self.release_bed(&world, block, &previous, state_id);
            }
        }
        self.get_entity().set_pose(EntityPose::Sleeping);
        self.get_entity()
            .set_synced_data(tracked_data::villager::SLEEPING_POS_ID, Some(bed_pos));

        // A bed in an unloaded chunk is left to the `check_bed_exists` check in the tick.
        let Some(state_id) = world.get_block_state_id_if_loaded(&bed_pos) else {
            return;
        };
        let block = Block::from_state_id(state_id);
        match lying_pos(bed_pos, block, BlockState::from_id(state_id)) {
            Some(lying) => {
                self.get_entity().set_pos(lying);
                if !WhiteBedLikeProperties::from_state_id(state_id).occupied {
                    BedBlock::set_occupied(true, &world, block, &bed_pos, state_id);
                }
            }
            None => self.stop_sleeping(),
        }
    }

    /// `sleeping_pos` can come from NBT, so leave the bed occupied while another villager sleeps
    /// on either half of it.
    fn release_bed(
        &self,
        world: &Arc<World>,
        block: &Block,
        bed_pos: &BlockPos,
        state_id: BlockStateId,
    ) {
        let entity_id = self.get_entity().entity_id;
        let halves = [*bed_pos, BedBlock::other_half_pos(bed_pos, state_id)];
        let bed_box =
            BoundingBox::from_block(&halves[0]).minmax(&BoundingBox::from_block(&halves[1]));
        let other_sleeper = world
            .get_entities_of_type_at_box(&bed_box, |entity_type| {
                entity_type == &EntityType::VILLAGER
            })
            .iter()
            .filter(|entity| entity.get_entity().entity_id != entity_id)
            .filter_map(|entity| entity.cast_any().downcast_ref::<Self>())
            .any(|villager| {
                villager
                    .sleeping_pos
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_some_and(|pos| halves.contains(&pos))
            });
        if !other_sleeper {
            BedBlock::set_occupied(false, world, block, bed_pos, state_id);
        }
    }

    pub fn wake_up(&self) {
        self.stop_sleeping();
        let time = self
            .get_entity()
            .world
            .load()
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age;
        self.mob_entity
            .with_brain(self, |brain| brain.set(types::LAST_WOKEN, time));
    }

    #[must_use]
    pub fn check_bed_exists(&self) -> bool {
        if !self.is_sleeping() {
            return false;
        }
        let Some(bed_pos) = *self
            .sleeping_pos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        else {
            return false;
        };
        let world = self.get_entity().world.load();
        let (block, state) = world.get_block_and_state(&bed_pos);
        block.has_tag(&BlockTag::MINECRAFT_BEDS) && get_sleep_height(state).is_some()
    }
}

/// Where a villager lies on the bed at `bed_pos`, or `None` if it can't sleep on that block.
fn lying_pos(bed_pos: BlockPos, block: &Block, state: &BlockState) -> Option<Vector3<f64>> {
    if !block.has_tag(&BlockTag::MINECRAFT_BEDS) {
        return None;
    }
    get_sleep_height(state).map(|height| bed_pos.to_f64().add_raw(0.0, height + ADJUST_HEIGHT, 0.0))
}

fn get_sleep_height(state: &BlockState) -> Option<f64> {
    state
        .get_block_collision_shapes()
        .map(|shape| shape.max.y)
        .reduce(f64::max)
}

#[cfg(test)]
mod tests {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::chunk::ChunkData;
    use pumpkin_world::world::BlockFlags;

    use super::*;
    use crate::entity::Entity;
    use crate::entity::ai::test_support::server;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn waking_from_a_restored_bed_keeps_it_occupied_for_its_sleeper()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let bed = BlockPos(Vector3::new(8, 64, 8));
        world.set_block_state(&bed, Block::WHITE_BED.default_state.id, BlockFlags::empty());
        let occupied =
            || WhiteBedLikeProperties::from_state_id(world.get_block_state(&bed).id).occupied;

        let sleeper = VillagerEntity::new(Entity::new(
            world.clone(),
            bed.to_f64(),
            &EntityType::VILLAGER,
        ));
        world.spawn_entity(sleeper.clone());
        assert!(sleeper.start_sleeping(bed));

        let intruder = VillagerEntity::new(Entity::new(
            world.clone(),
            bed.to_f64(),
            &EntityType::VILLAGER,
        ));
        intruder.restore_sleeping_pos(bed);
        intruder.stop_sleeping();
        assert!(occupied());

        let other_half = BedBlock::other_half_pos(&bed, world.get_block_state(&bed).id);
        intruder.restore_sleeping_pos(other_half);
        intruder.stop_sleeping();
        assert!(occupied());

        sleeper.stop_sleeping();
        assert!(!occupied());
        server.shutdown().await;
        Ok(())
    }
}
