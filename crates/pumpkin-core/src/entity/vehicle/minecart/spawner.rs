use arc_swap::ArcSwap;
use pumpkin_data::entity::EntityStatus;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use pumpkin_util::math::position::BlockPos;

use crate::{
    block::entities::{BlockEntity, mob_spawner::MobSpawnerBlockEntity},
    entity::Entity,
};

/// Like Java’s `BaseSpawner`, both hosts share spawn state and delay handling.
/// A cart supplies its live position and uses an entity event on reset.
pub(super) struct SpawnerMinecart(ArcSwap<MobSpawnerBlockEntity>);

impl SpawnerMinecart {
    pub(super) fn new() -> Self {
        Self(ArcSwap::from_pointee(MobSpawnerBlockEntity::new(
            BlockPos::ZERO,
            None,
        )))
    }

    pub(super) fn tick(&self, entity: &Entity) {
        let world = entity.world.load_full();
        self.0
            .load_full()
            .tick_at(&world, entity.block_pos.load(), || {
                world.broadcast_entity_event(entity, EntityStatus::Jump, ActorEventID::None);
            });
    }

    pub(super) fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.0.load().write_spawner_nbt(nbt);
    }

    pub(super) fn read_nbt(&self, nbt: &NbtCompound) {
        self.0
            .store(std::sync::Arc::new(MobSpawnerBlockEntity::from_nbt(
                nbt,
                BlockPos::ZERO,
            )));
    }
}
