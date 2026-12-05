use crate::block::entities::BlockEntity;
use crate::entity::{
    EntityBase, ai::brain::memory::types, living::LivingEntity, mob::raider::is_raider,
};
use crate::plugin::block::bell_resonate::BellResonateEvent;
use crate::world::World;
use arc_swap::ArcSwapOption;
use crossbeam::atomic::AtomicCell;
use pumpkin_data::block_properties::HorizontalFacing;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{effect::StatusEffect, potion::Effect};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos};
use std::any::Any;
use std::sync::{Arc, Weak};

const DURATION: i32 = 50;
const GLOW_DURATION: i32 = 60;
const MIN_TICKS_BETWEEN_SEARCHES: i64 = 60;
const MAX_RESONATION_TICKS: i32 = 40;
const TICKS_BEFORE_RESONATION: i32 = 5;
const HEAR_BELL_RADIUS: f64 = 32.0;
const HIGHLIGHT_RAIDERS_RADIUS: f64 = 48.0;

struct NearbyEntities {
    last_search: i64,
    entities: Vec<Weak<dyn EntityBase>>,
}

pub struct BellBlockEntity {
    pub position: BlockPos,
    pub last_side_hit: AtomicCell<Option<HorizontalFacing>>,
    pub ring_ticks: AtomicCell<i32>,
    pub ringing: AtomicCell<bool>,
    nearby_entities: ArcSwapOption<NearbyEntities>,
    resonating: AtomicCell<bool>,
    resonate_time: AtomicCell<i32>,
}

impl BellBlockEntity {
    pub(crate) const EVENT_BELL_RING: u8 = 1;
    pub const ID: &'static str = "minecraft:bell";
    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            nearby_entities: ArcSwapOption::empty(),
            last_side_hit: AtomicCell::new(None),
            ring_ticks: AtomicCell::new(0),
            resonate_time: AtomicCell::new(0),
            resonating: AtomicCell::new(false),
            ringing: AtomicCell::new(false),
        }
    }
    pub fn activate(&self, direction: HorizontalFacing) {
        self.last_side_hit.store(Some(direction));
        if self.ringing.load() {
            self.ring_ticks.store(0);
        } else {
            self.ringing.store(true);
        }
    }

    pub(crate) fn trigger_ring(&self, world: &World, direction: HorizontalFacing) {
        let now = world.get_world_age();
        if self
            .nearby_entities
            .load()
            .as_ref()
            .is_none_or(|cache| now > cache.last_search + MIN_TICKS_BETWEEN_SEARCHES)
        {
            let bounds =
                BoundingBox::from_block(&self.position).expand_all(HIGHLIGHT_RAIDERS_RADIUS);
            let entities = world
                .get_entities_at_box(&bounds)
                .into_iter()
                .filter(|entity| entity.get_living_entity().is_some())
                .map(|entity| Arc::downgrade(&entity))
                .collect();
            self.nearby_entities.store(Some(Arc::new(NearbyEntities {
                last_search: now,
                entities,
            })));
        }
        if let Some(cache) = self.nearby_entities.load().as_ref() {
            for listener in self.listeners(cache, HEAR_BELL_RADIUS) {
                if let Some(mob) = listener.get_mob() {
                    mob.get_mob_entity()
                        .with_brain(mob, |brain| brain.set(types::HEARD_BELL_TIME, now));
                }
            }
        }
        self.resonate_time.store(0);
        self.activate(direction);
    }

    fn listeners<'a>(
        &self,
        cache: &'a NearbyEntities,
        radius: f64,
    ) -> impl Iterator<Item = Arc<dyn EntityBase>> + 'a {
        let center = self.position.to_centered_f64();
        cache
            .entities
            .iter()
            .filter_map(Weak::upgrade)
            .filter(move |listener| {
                !listener.get_entity().is_removed()
                    && listener
                        .get_living_entity()
                        .is_some_and(LivingEntity::is_alive)
                    && center.squared_distance_to_vec(&listener.get_entity().pos.load())
                        < radius * radius
            })
    }

    fn make_raiders_glow(&self, world: &Arc<World>, cache: &NearbyEntities) {
        if let Some(server) = world.server.upgrade() {
            let event = BellResonateEvent::new(self.position, world.clone());
            if server
                .plugin_manager
                .fire_blocking(&server, event)
                .cancelled
            {
                return;
            }
        }
        for raider in self.listeners(cache, HIGHLIGHT_RAIDERS_RADIUS) {
            if is_raider(raider.get_entity().entity_type)
                && let Some(living) = raider.get_living_entity()
            {
                living.add_effect(Effect {
                    effect_type: &StatusEffect::GLOWING,
                    duration: GLOW_DURATION,
                    amplifier: 0,
                    ambient: false,
                    show_particles: true,
                    show_icon: true,
                    blend: false,
                });
            }
        }
    }
}

impl BlockEntity for BellBlockEntity {
    fn write_nbt(&self, _nbt: &mut NbtCompound) {}

    fn from_nbt(_nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        Self::new(position)
    }

    fn tick(&self, world: &Arc<World>) {
        if self.ringing.load() {
            self.ring_ticks.fetch_add(1);
        }
        if self.ring_ticks.load() >= DURATION {
            self.ringing.store(false);
            self.ring_ticks.store(0);
        }
        if self.ring_ticks.load() >= TICKS_BEFORE_RESONATION
            && self.resonate_time.load() == 0
            && let Some(cache) = self.nearby_entities.load().as_ref()
            && self
                .listeners(cache, HEAR_BELL_RADIUS)
                .any(|entity| is_raider(entity.get_entity().entity_type))
        {
            self.resonating.store(true);
            world.play_sound_fine(
                Sound::BlockBellResonate,
                SoundCategory::Blocks,
                &self.position.to_centered_f64(),
                1.0,
                1.0,
            );
        }

        if self.resonating.load() {
            if self.resonate_time.load() < MAX_RESONATION_TICKS {
                self.resonate_time.fetch_add(1);
            } else {
                if let Some(cache) = self.nearby_entities.load().as_ref() {
                    self.make_raiders_glow(world, cache);
                }
                self.resonating.store(false);
            }
        }
    }

    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        let direction = match self.last_side_hit.load() {
            Some(HorizontalFacing::South) => 0,
            Some(HorizontalFacing::West) => 1,
            Some(HorizontalFacing::North) => 2,
            Some(HorizontalFacing::East) => 3,
            None => 255,
        };
        Some(
            super::bedrock::BedrockBlockActorBuilder::new("Bell", self.position)
                .movable(false)
                .put_bool("Ringing", self.ringing.load())
                .put_int("Ticks", self.ring_ticks.load())
                .put_int("Direction", direction)
                .finish(),
        )
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{Entity, ai::test_support, living::LivingEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    #[tokio::test]
    async fn resonance_uses_the_ring_snapshot_and_current_distance()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let bell = BellBlockEntity::new(BlockPos::new(0, 64, 0));
        let spawn = |ty, offset| {
            let entity = Arc::new(LivingEntity::new(Entity::new(
                world.clone(),
                Vector3::new(0.5 + offset, 64.5, 0.5),
                ty,
            )));
            world.spawn_entity(entity.clone());
            entity
        };
        let near = spawn(&EntityType::ILLUSIONER, HEAR_BELL_RADIUS);
        let far = spawn(&EntityType::PILLAGER, 47.0);
        let outside = spawn(&EntityType::WITCH, HIGHLIGHT_RAIDERS_RADIUS);
        let bystander = spawn(&EntityType::IRON_GOLEM, 2.0);
        bell.trigger_ring(&world, HorizontalFacing::East);
        let late = spawn(&EntityType::ILLUSIONER, 4.0);
        for _ in 0..DURATION {
            bell.tick(&world);
        }
        assert!(!far.has_effect(&StatusEffect::GLOWING));
        near.entity.set_pos(Vector3::new(15.0, 64.5, 0.5));
        bell.trigger_ring(&world, HorizontalFacing::North);
        for _ in 0..(TICKS_BEFORE_RESONATION + MAX_RESONATION_TICKS - 1) {
            bell.tick(&world);
        }
        assert!(!near.has_effect(&StatusEffect::GLOWING));
        bell.tick(&world);
        for raider in [near.as_ref(), far.as_ref()] {
            assert_eq!(
                raider
                    .get_effect(&StatusEffect::GLOWING)
                    .map(|e| e.duration),
                Some(GLOW_DURATION)
            );
        }
        for other in [&outside, &late, &bystander] {
            assert!(!other.has_effect(&StatusEffect::GLOWING));
        }
        world.level_time.lock().unwrap().world_age += MIN_TICKS_BETWEEN_SEARCHES + 1;
        bell.trigger_ring(&world, HorizontalFacing::West);
        for _ in 0..DURATION {
            bell.tick(&world);
        }
        assert!(late.has_effect(&StatusEffect::GLOWING));
        world.level.shutdown().await;
        Ok(())
    }
}
