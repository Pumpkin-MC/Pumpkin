use arc_swap::ArcSwap;
use pumpkin_data::entity::EntityStatus;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;

use crate::{block::entities::mob_spawner::BaseSpawner, entity::Entity};

/// Vanilla `MinecartSpawner`.
pub(super) struct SpawnerMinecart(ArcSwap<BaseSpawner>);

impl SpawnerMinecart {
    pub(super) fn new() -> Self {
        Self(ArcSwap::from_pointee(BaseSpawner::new(None)))
    }

    pub(super) fn tick(&self, entity: &Entity) {
        let world = entity.world.load();
        let pos = entity.block_pos.load();
        self.0.load_full().tick(
            &world,
            pos,
            || {},
            || {
                world.broadcast_entity_event(entity, EntityStatus::Jump, ActorEventID::None);
            },
        );
    }

    pub(super) fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.0.load().write_nbt(nbt);
    }

    pub(super) fn read_nbt(&self, nbt: &NbtCompound) {
        self.0
            .store(std::sync::Arc::new(BaseSpawner::from_nbt(nbt)));
    }
}
