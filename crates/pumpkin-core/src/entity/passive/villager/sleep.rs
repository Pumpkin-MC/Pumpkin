use pumpkin_data::Block;
use pumpkin_data::entity::EntityPose;
use pumpkin_data::tag::{Block as BlockTag, Taggable};
use pumpkin_data::tracked_data;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

use crate::block::blocks::bed::BedBlock;
use crate::entity::EntityBase;
use crate::entity::ai::brain::memory::types;

use super::VillagerEntity;

const ADJUST_HEIGHT: f64 = 0.125;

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
        if !block.has_built_in_tag(&BlockTag::MINECRAFT_BEDS) {
            return false;
        }
        let Some(height) = BedBlock::get_sleep_height(state) else {
            return false;
        };

        self.get_entity()
            .set_pos(bed_pos.to_f64().add_raw(0.0, height + ADJUST_HEIGHT, 0.0));
        BedBlock::set_occupied(true, &world, block, &bed_pos, state.id);
        self.get_entity().set_pose(EntityPose::Sleeping);
        self.get_entity()
            .set_synced_data(tracked_data::villager::SLEEPING_POS_ID, Some(bed_pos));
        self.get_entity().set_velocity(Vector3::default());
        *self
            .sleeping_pos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(bed_pos);
        self.get_entity()
            .world
            .load()
            .mark_trading_or_sleeping_villager_active();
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
            if block.has_built_in_tag(&BlockTag::MINECRAFT_BEDS) {
                BedBlock::set_occupied(false, &world, block, &bed_pos, state_id);

                BedBlock::stand_up(self.get_entity(), &world, &bed_pos, state_id);
            }
        }

        let position = self.get_entity().pos.load();
        self.get_entity().set_pose(EntityPose::Standing);
        self.get_entity().set_pos(position);
        self.get_entity()
            .set_synced_data(tracked_data::villager::SLEEPING_POS_ID, None::<BlockPos>);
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
        block.has_built_in_tag(&BlockTag::MINECRAFT_BEDS)
            && BedBlock::get_sleep_height(state).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::Entity;
    use crate::test_support::{ChangedTags, TestWorld, runs_alone};
    use pumpkin_data::{entity::EntityType, tag::RegistryKey};
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    #[tokio::test]
    async fn a_villager_keeps_sleeping_in_a_bed_no_tag_lists() {
        if !runs_alone() {
            return;
        }
        let world = TestWorld::new();
        let bed = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(bed.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(&bed, Block::WHITE_BED.default_state.id, BlockFlags::empty());
        let _tags = ChangedTags::load(RegistryKey::Block, &[(&BlockTag::MINECRAFT_BEDS, &[])]);
        let villager = VillagerEntity::new(Entity::new(
            world.clone(),
            bed.to_f64(),
            &EntityType::VILLAGER,
        ));
        assert!(villager.start_sleeping(bed));
        assert!(villager.check_bed_exists());
        world.set_block_state(&bed, Block::STONE.default_state.id, BlockFlags::empty());
        assert!(!villager.check_bed_exists());
    }
}
