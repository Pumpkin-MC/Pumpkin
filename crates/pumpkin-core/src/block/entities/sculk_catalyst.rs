use super::BlockEntity;
use crate::entity::EntityBase;
use crate::world::{
    World,
    game_event::{GameEventContext, GameEventListener},
};
use pumpkin_data::{
    Block, block_properties::SculkCatalystLikeProperties, game_event::GameEvent,
    particle::Particle, sound::Sound,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::RandomImpl;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockFlags;
use std::sync::{Arc, Mutex};

pub struct SculkCatalystBlockEntity {
    pub position: BlockPos,
    pub decay_delay: Mutex<i32>,
}

impl BlockEntity for SculkCatalystBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &pumpkin_nbt::compound::NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let decay_delay = nbt.get_int("decay_delay").unwrap_or(0);
        Self {
            position,
            decay_delay: Mutex::new(decay_delay),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        if let Ok(decay_delay) = self.decay_delay.lock() {
            nbt.put_int("decay_delay", *decay_delay);
        }
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        nbt.put_int("decay_delay", *self.decay_delay.try_lock().ok()?);
        Some(nbt)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn game_event_listener(&self) -> Option<&dyn GameEventListener> {
        Some(self)
    }
}

impl SculkCatalystBlockEntity {
    pub const ID: &'static str = "minecraft:sculk_catalyst";
    #[must_use]
    pub const fn new(position: BlockPos) -> Self {
        Self {
            position,
            decay_delay: Mutex::new(0),
        }
    }

    fn bloom(&self, world: &Arc<World>) {
        let state = world.get_block_state(&self.position);
        if state.id.to_block() != &Block::SCULK_CATALYST {
            return;
        }
        let mut properties = SculkCatalystLikeProperties::from_state_id(state.id);
        properties.bloom = true;
        if world
            .set_block_state_if(
                &self.position,
                properties.to_state_id(&Block::SCULK_CATALYST),
                BlockFlags::NOTIFY_ALL,
                |id| Block::from_state_id(id) == &Block::SCULK_CATALYST,
            )
            .is_none()
        {
            return;
        }
        world.schedule_block_tick(
            &Block::SCULK_CATALYST,
            self.position,
            8,
            TickPriority::Normal,
        );
        world.spawn_particles(
            Particle::SculkSoul,
            Vector3::new(
                f64::from(self.position.0.x) + 0.5,
                f64::from(self.position.0.y) + 1.15,
                f64::from(self.position.0.z) + 0.5,
            ),
            2,
            Vector3::new(0.2, 0.0, 0.2),
            0.0,
        );
        let pitch = {
            let mut random = world
                .random
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            random.next_f32().mul_add(0.4, 0.6)
        };
        world.play_sound_fine(
            Sound::BlockSculkCatalystBloom,
            pumpkin_data::sound::SoundCategory::Blocks,
            &self.position.to_centered_f64(),
            2.0,
            pitch,
        );
    }
}

impl GameEventListener for SculkCatalystBlockEntity {
    fn listens_by_distance(&self) -> bool {
        true
    }
    fn listener_position(&self) -> Vector3<f64> {
        self.position.to_centered_f64()
    }

    fn listener_radius(&self) -> i32 {
        8
    }

    fn handle_game_event(
        &self,
        world: &World,
        event: GameEvent,
        context: &GameEventContext<'_>,
        _source_position: Vector3<f64>,
    ) -> bool {
        if event != GameEvent::EntityDie {
            return false;
        }
        let Some(source) = context.source_entity else {
            return false;
        };
        let Some(mob) = source.get_living_entity() else {
            return false;
        };
        if mob.was_experience_consumed() {
            return true;
        }
        // Claim the death event without consuming XP until sculk charges are supported.
        if context
            .sculk_catalyst_handled
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            return true;
        }

        let killer = mob
            .get_last_damage_source()
            .and_then(|(_, entity_id)| world.get_entity_by_id(entity_id));
        let experience = source.get_experience_reward(killer.as_deref());
        if source.should_drop_experience() && experience > 0 {
            let attacker = mob.get_last_hurt_by_mob();
            if let Some(player) = attacker.as_deref().and_then(EntityBase::get_player) {
                player.trigger_kill_mob_near_sculk_catalyst(source);
            }
        }
        self.bloom(&source.get_entity().world.load_full());
        true
    }
}

#[cfg(test)]
#[tokio::test]
async fn only_the_nearest_catalyst_blooms_without_consuming_uncharged_experience()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{ai::test_support, r#type::from_type};
    use pumpkin_data::entity::EntityType;
    use pumpkin_world::chunk::ChunkData;

    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let positions = [BlockPos::new(1, 64, 1), BlockPos::new(6, 64, 1)];
    world
        .level
        .loaded_chunks
        .insert(positions[0].chunk_position(), ChunkData::empty_sync(0, 0));
    let victim = from_type(
        &EntityType::PIG,
        Vector3::new(2.5, 64.5, 1.5),
        &world,
        uuid::Uuid::new_v4(),
    );
    for (source_x, nearest) in [(2.5, 0), (5.5, 1)] {
        for position in positions {
            world.set_block_state(
                &position,
                Block::SCULK_CATALYST.default_state.id,
                BlockFlags::FORCE_STATE,
            );
        }
        let source = Vector3::new(source_x, 64.5, 1.5);
        victim.get_entity().set_pos(source);
        world.emit_game_event_with_context(
            GameEvent::EntityDie.name(),
            source,
            &GameEventContext::new(Some(victim.as_ref()), None),
        );
        for (index, position) in positions.iter().enumerate() {
            assert_eq!(
                SculkCatalystLikeProperties::from_state_id(world.get_block_state_id(position))
                    .bloom,
                index == nearest
            );
        }
        assert!(
            !victim
                .get_living_entity()
                .ok_or("Missing living entity")?
                .was_experience_consumed()
        );
    }
    world.level.shutdown().await;
    Ok(())
}
