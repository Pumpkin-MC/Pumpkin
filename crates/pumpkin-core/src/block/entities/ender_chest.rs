use pumpkin_data::Block;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::random::xoroshiro128::Xoroshiro;
use pumpkin_util::random::{RandomImpl, get_seed};
use std::any::Any;
use std::sync::Arc;

use crate::block::viewer::{ViewerCountListener, ViewerCountTracker, ViewerCountTrackerExt};
use crate::world::World;

use super::BlockEntity;

pub struct EnderChestBlockEntity {
    pub position: BlockPos,

    // Viewer
    viewers: Arc<ViewerCountTracker>,
}

impl BlockEntity for EnderChestBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(_nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        Self {
            position,
            viewers: Arc::new(ViewerCountTracker::at(position)),
        }
    }

    fn write_nbt(&self, _nbt: &mut NbtCompound) {}

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        Some(NbtCompound::new())
    }

    fn viewer_tracker(&self) -> Option<&ViewerCountTracker> {
        Some(&self.viewers)
    }

    fn is_active_ticker(&self) -> bool {
        self.viewers.has_pending_change()
    }

    fn set_ticker_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.viewers.set_on_change(wake);
    }

    fn tick(&self, world: &Arc<World>) {
        self.viewers
            .update_viewer_count::<Self>(self, world, &self.position);
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        Some(super::bedrock::build_container_actor(
            "EnderChest",
            self.position,
            None,
        ))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl ViewerCountListener for EnderChestBlockEntity {
    fn on_container_open(&self, world: &Arc<World>, _position: &BlockPos) {
        self.play_sound(world, Sound::BlockEnderChestOpen);
    }

    fn on_container_close(&self, world: &Arc<World>, _position: &BlockPos) {
        self.play_sound(world, Sound::BlockEnderChestClose);
    }

    fn on_viewer_count_update(&self, world: &Arc<World>, position: &BlockPos, _old: u16, new: u16) {
        world.add_synced_block_event(
            *position,
            &Block::ENDER_CHEST,
            Self::LID_ANIMATION_EVENT_TYPE,
            new as u8,
        );
    }
}

impl EnderChestBlockEntity {
    pub const LID_ANIMATION_EVENT_TYPE: u8 = 1;
    pub const ID: &'static str = "minecraft:ender_chest";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            viewers: Arc::new(ViewerCountTracker::at(position)),
        }
    }

    #[must_use]
    pub fn get_tracker(&self) -> Arc<ViewerCountTracker> {
        self.viewers.clone()
    }

    fn play_sound(&self, world: &Arc<World>, sound: Sound) {
        let mut rng = Xoroshiro::from_seed(get_seed());

        world.play_sound_fine(
            sound,
            SoundCategory::Blocks,
            &self.position.to_centered_f64(),
            0.5,
            rng.next_f32() * 0.1 + 0.9,
        );
    }
}
