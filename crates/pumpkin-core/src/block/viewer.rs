use std::sync::{Arc, atomic::Ordering};

use pumpkin_util::math::position::BlockPos;

use crate::{block::entities::BlockEntity, world::World};

pub use pumpkin_inventory::ViewerCountTracker;

pub(crate) fn change_viewers(
    source: &dyn crate::entity::EntityBase,
    inventory: &dyn pumpkin_inventory::Inventory,
    opening: bool,
) {
    use pumpkin_data::game_event::GameEvent;
    let world = source.get_entity().world.load();
    let event = if opening {
        GameEvent::ContainerOpen
    } else {
        GameEvent::ContainerClose
    };
    inventory.change_viewers(opening, &mut |tracker| {
        if world
            .get_block_entity(&tracker.position)
            .is_some_and(|entity| {
                entity
                    .viewer_tracker()
                    .is_some_and(|live| std::ptr::eq(live, tracker))
            })
        {
            world.game_event(Some(source), event, tracker.position.to_centered_f64());
        }
    });
}

pub trait ViewerCountTrackerExt {
    fn update_viewer_count<T>(&self, entity: &T, world: &Arc<World>, position: &BlockPos)
    where
        T: BlockEntity + ViewerCountListener + 'static;
}

impl ViewerCountTrackerExt for ViewerCountTracker {
    fn update_viewer_count<T>(&self, entity: &T, world: &Arc<World>, position: &BlockPos)
    where
        T: BlockEntity + ViewerCountListener + 'static,
    {
        let current = self.current.load(Ordering::Relaxed);
        let old = self.old.swap(current, Ordering::Relaxed);
        if old != current {
            match (old, current) {
                (n, 0) if n > 0 => {
                    entity.on_container_close(world, position);
                }
                (0, n) if n > 0 => {
                    entity.on_container_open(world, position);
                }
                _ => {}
            }

            entity.on_viewer_count_update(world, position, old, current);
        }
    }
}

pub trait ViewerCountListener: Send + Sync {
    fn on_container_open(&self, _world: &Arc<World>, _position: &BlockPos) {}

    fn on_container_close(&self, _world: &Arc<World>, _position: &BlockPos) {}

    fn on_viewer_count_update(
        &self,
        _world: &Arc<World>,
        _position: &BlockPos,
        _old: u16,
        _new: u16,
    ) {
    }
}
