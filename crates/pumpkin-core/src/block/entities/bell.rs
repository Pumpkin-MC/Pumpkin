use crate::block::entities::BlockEntity;
use crate::entity::EntityBase;
use crate::entity::ai::brain::memory::{MemoryStatus, types};
use crate::entity::living::LivingEntity;
use crate::world::World;
use crossbeam::atomic::AtomicCell;
use pumpkin_data::block_properties::HorizontalFacing;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::potion::Effect;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockDirection, HorizontalFacingExt};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use std::any::Any;
use std::sync::{Arc, Mutex, Weak};

pub struct BellBlockEntity {
    pub position: BlockPos,
    pub last_side_hit: AtomicCell<Option<HorizontalFacing>>,
    pub ring_ticks: AtomicCell<i32>,
    pub ringing: AtomicCell<bool>,
    resonating: AtomicCell<bool>,
    resonate_time: AtomicCell<i32>,
    last_ring_timestamp: AtomicCell<i64>,
    nearby_entities: Mutex<Option<Vec<Weak<dyn EntityBase>>>>,
}

impl BellBlockEntity {
    pub const ID: &'static str = "minecraft:bell";
    pub const EVENT_RING: u8 = 1;
    const DURATION: i32 = 50;
    const TICKS_BEFORE_RESONATION: i32 = 5;
    const TICKS_UNTIL_RESONATION_FINISH: i32 = 40;
    const SEARCH_RADIUS: f64 = 48.0;
    const HEAR_BELL_RADIUS: f64 = 32.0;
    const HIGHLIGHT_RAIDERS_TICKS: i32 = 60;
    const ENTITY_CACHE_TICKS: i64 = 60;

    #[must_use]
    pub const fn new(position: BlockPos) -> Self {
        Self {
            position,
            last_side_hit: AtomicCell::new(None),
            ring_ticks: AtomicCell::new(0),
            resonate_time: AtomicCell::new(0),
            resonating: AtomicCell::new(false),
            ringing: AtomicCell::new(false),
            last_ring_timestamp: AtomicCell::new(0),
            nearby_entities: Mutex::new(None),
        }
    }

    pub fn activate(&self, world: &World, direction: HorizontalFacing) {
        self.last_side_hit.store(Some(direction));
        if self.ringing.load() {
            self.ring_ticks.store(0);
        } else {
            self.ringing.store(true);
        }
        world.add_synced_block_event(
            self.position,
            &Block::BELL,
            Self::EVENT_RING,
            direction.to_block_direction().to_index(),
        );
    }

    pub fn trigger_event(&self, world: &Arc<World>, event_type: u8, data: u8) -> bool {
        if event_type != Self::EVENT_RING {
            return false;
        }
        self.update_entities(world);
        self.resonate_time.store(0);
        if let Some(direction) =
            BlockDirection::from_index(data).and_then(|dir| dir.to_horizontal_facing())
        {
            self.last_side_hit.store(Some(direction));
        }
        self.ring_ticks.store(0);
        self.ringing.store(true);
        true
    }

    fn update_entities(&self, world: &Arc<World>) {
        let game_time = world.get_world_age();
        let entities: Vec<Arc<dyn EntityBase>> = {
            let mut cache = self
                .nearby_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if game_time > self.last_ring_timestamp.load() + Self::ENTITY_CACHE_TICKS
                || cache.is_none()
            {
                self.last_ring_timestamp.store(game_time);
                let area = BoundingBox::from_block(&self.position).expand(
                    Self::SEARCH_RADIUS,
                    Self::SEARCH_RADIUS,
                    Self::SEARCH_RADIUS,
                );
                let found: Vec<Arc<dyn EntityBase>> = world
                    .get_all_at_box(&area)
                    .into_iter()
                    .filter(|entity| entity.get_living_entity().is_some())
                    .collect();
                *cache = Some(found.iter().map(Arc::downgrade).collect());
                found
            } else {
                cache
                    .as_ref()
                    .map(|list| list.iter().filter_map(Weak::upgrade).collect())
                    .unwrap_or_default()
            }
        };

        let center = self.position.to_centered_f64();
        let hear_sq = Self::HEAR_BELL_RADIUS * Self::HEAR_BELL_RADIUS;
        for entity in entities {
            let base = entity.get_entity();
            if !entity
                .get_living_entity()
                .is_some_and(LivingEntity::is_alive)
                || base.is_removed()
                || center.squared_distance_to_vec(&base.pos.load()) >= hear_sq
            {
                continue;
            }
            if let Some(mob) = entity.get_mob() {
                mob.get_mob_entity().with_brain(mob, |brain| {
                    if brain.check(types::HEARD_BELL_TIME.id(), MemoryStatus::Registered) {
                        brain.set(types::HEARD_BELL_TIME, game_time);
                    }
                });
            }
        }
    }

    fn is_raider_within_range(&self, entity: &dyn EntityBase, radius: f64) -> bool {
        let base = entity.get_entity();
        entity
            .get_living_entity()
            .is_some_and(LivingEntity::is_alive)
            && !base.is_removed()
            && self
                .position
                .to_centered_f64()
                .squared_distance_to_vec(&base.pos.load())
                < radius * radius
            && base
                .entity_type
                .has_tag(&tag::EntityType::MINECRAFT_RAIDERS)
    }

    pub fn raiders_hear_bell(&self) -> bool {
        let cache = self
            .nearby_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.as_ref().is_some_and(|list| {
            list.iter()
                .filter_map(Weak::upgrade)
                .any(|entity| self.is_raider_within_range(entity.as_ref(), Self::HEAR_BELL_RADIUS))
        })
    }

    fn make_raiders_glow(&self) {
        let entities: Vec<Arc<dyn EntityBase>> = {
            let cache = self
                .nearby_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cache
                .as_ref()
                .map(|list| list.iter().filter_map(Weak::upgrade).collect())
                .unwrap_or_default()
        };
        let effect = Effect {
            effect_type: &StatusEffect::GLOWING,
            duration: Self::HIGHLIGHT_RAIDERS_TICKS,
            amplifier: 0,
            ambient: false,
            show_particles: true,
            show_icon: true,
            blend: true,
        };
        for entity in entities {
            if self.is_raider_within_range(entity.as_ref(), Self::SEARCH_RADIUS)
                && let Some(living) = entity.get_living_entity()
            {
                living.add_effect(effect.clone());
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

    fn is_ticking(&self) -> bool {
        true
    }

    fn tick(&self, world: &Arc<World>) {
        if self.ringing.load() {
            self.ring_ticks.fetch_add(1);
        }
        if self.ring_ticks.load() >= Self::DURATION {
            self.ringing.store(false);
            self.ring_ticks.store(0);
        }
        if self.ring_ticks.load() >= Self::TICKS_BEFORE_RESONATION
            && self.resonate_time.load() == 0
            && self.raiders_hear_bell()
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
            if self.resonate_time.load() < Self::TICKS_UNTIL_RESONATION_FINISH {
                self.resonate_time.fetch_add(1);
            } else {
                let mut event = crate::plugin::block::bell_resonate::BellResonateEvent::new(
                    self.position,
                    world.clone(),
                );
                if let Some(server) = world.server.upgrade() {
                    event = server.plugin_manager.fire_blocking(&server, event);
                }
                if !event.cancelled {
                    self.make_raiders_glow();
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
    use crate::block::blocks::redstone::bell::{BellBlock, ring_bell};
    use crate::block::{BlockBehaviour, OnSyncedBlockEventArgs};
    use crate::entity::ai::test_support::{self, world};
    use crate::world::{BlockInteraction, Explosion};
    use pumpkin_data::Block;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::entity::EntityType;
    use pumpkin_data::game_rules::{GameRule, GameRuleValue};
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::MultiVersionJavaPacket;
    use pumpkin_protocol::java::client::play::{CBlockEvent, CKeepAlive};
    use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::chunk::ChunkData;
    use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
    use pumpkin_world::world::BlockFlags;
    use tokio::io::BufReader;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn breeze_burst_sends_one_bell_event_when_mob_griefing_is_enabled() -> TestResult {
        use crate::entity::ai::test_support::read_java_packets_through_marker;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        *world.active_chunks.write().map_err(|_| "active chunks")? =
            Arc::new(std::iter::once(pos.chunk_position()).collect());
        world.set_block_state(&pos, Block::BELL.default_state.id, BlockFlags::empty());
        let bell = Arc::new(BellBlockEntity::new(pos));
        world.add_block_entity(bell.clone());

        let (viewer, peer) = test_support::java_sound_recipient(&server, &world, "BellViewer")?;
        viewer.get_entity().set_pos(Vector3::new(8.5, 64.0, 15.0));
        viewer.watched_section.store(Cylindrical::new(
            pos.chunk_position(),
            std::num::NonZeroU8::new(8).ok_or("Missing view distance")?,
        ));
        let client = viewer.client.java().ok_or("Missing Java client")?;
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        let center = Vector3::new(9.1, 64.1, 8.5);
        let charge = crate::entity::r#type::from_type(
            &EntityType::BREEZE_WIND_CHARGE,
            center,
            &world,
            Uuid::new_v4(),
        );
        let burst = Explosion::new(3.0, center, BlockInteraction::TriggerBlock)
            .with_source(charge.as_ref());

        for (marker, enabled) in [(1, false), (2, true)] {
            assert!(world.set_game_rule(&GameRule::MobGriefing, GameRuleValue::Bool(enabled)));
            assert!(!bell.ringing.load());
            burst.explode(&world);
            world.flush_synced_block_events();
            assert_eq!(bell.ringing.load(), enabled);
            assert!(client.try_send_packet(&CKeepAlive::new(marker)));
            let packets =
                read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, marker).await?;
            let bell_events = packets
                .iter()
                .filter(|packet| packet.id == CBlockEvent::to_id(CURRENT_MC_VERSION))
                .count();
            assert_eq!(bell_events, usize::from(enabled));
        }

        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn block_event_reaches_players_within_64_blocks_only() -> TestResult {
        use crate::entity::ai::test_support::read_java_packets_through_marker;

        // Vanilla `runBlockEvents` sends to players within 64 blocks, not to chunk viewers.
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        *world.active_chunks.write().map_err(|_| "active chunks")? =
            Arc::new(std::iter::once(pos.chunk_position()).collect());
        world.set_block_state(&pos, Block::BELL.default_state.id, BlockFlags::empty());
        world.add_block_entity(Arc::new(BellBlockEntity::new(pos)));

        let mut viewers = Vec::new();
        for (name, x) in [("NearViewer", 8.0 + 63.5), ("FarViewer", 8.0 + 64.5)] {
            let (viewer, peer) = test_support::java_sound_recipient(&server, &world, name)?;
            viewer.get_entity().set_pos(Vector3::new(x, 64.0, 8.0));
            viewer.watched_section.store(Cylindrical::new(
                pos.chunk_position(),
                std::num::NonZeroU8::new(8).ok_or("Missing view distance")?,
            ));
            viewers.push((viewer, TCPNetworkDecoder::new(BufReader::new(peer))));
        }

        world.add_synced_block_event(pos, &Block::BELL, BellBlockEntity::EVENT_RING, 2);
        world.flush_synced_block_events();
        for ((viewer, decoder), expected) in viewers.iter_mut().zip([1, 0]) {
            let client = viewer.client.java().ok_or("Missing Java client")?;
            assert!(client.try_send_packet(&CKeepAlive::new(1)));
            let packets = read_java_packets_through_marker(decoder, CURRENT_MC_VERSION, 1).await?;
            let bell_events = packets
                .iter()
                .filter(|packet| packet.id == CBlockEvent::to_id(CURRENT_MC_VERSION))
                .count();
            assert_eq!(bell_events, expected);
        }

        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn bell_ring_syncs_event_sets_villager_memory_and_glows_raiders() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        for chunk_x in -3..=3 {
            for chunk_z in -3..=3 {
                world.level.loaded_chunks.insert(
                    Vector2::new(chunk_x, chunk_z),
                    ChunkData::empty_sync(chunk_x, chunk_z),
                );
            }
        }
        *world.active_chunks.write().map_err(|_| "active chunks")? = Arc::new(
            (-3..=3)
                .flat_map(|x| (-3..=3).map(move |z| Vector2::new(x, z)))
                .collect(),
        );

        let pos = BlockPos::new(0, 64, 0);
        world.set_block_state(&pos, Block::BELL.default_state.id, BlockFlags::NOTIFY_ALL);
        let block_entity = world
            .get_live_block_entity(&pos)
            .ok_or("placing the bell did not register a block entity")?;
        let bell = block_entity
            .as_any()
            .downcast_ref::<BellBlockEntity>()
            .ok_or("placing the bell registered the wrong block entity type")?;

        let near_raider = crate::entity::r#type::from_type(
            &EntityType::PILLAGER,
            Vector3::new(10.5, 64.0, 0.5),
            &world,
            Uuid::new_v4(),
        );
        let far_raider = crate::entity::r#type::from_type(
            &EntityType::PILLAGER,
            Vector3::new(40.5, 64.0, 0.5),
            &world,
            Uuid::new_v4(),
        );
        let boundary_raider = crate::entity::r#type::from_type(
            &EntityType::PILLAGER,
            Vector3::new(48.5, 64.5, 0.5),
            &world,
            Uuid::new_v4(),
        );
        let villager = crate::entity::r#type::from_type(
            &EntityType::VILLAGER,
            Vector3::new(5.5, 64.0, 0.5),
            &world,
            Uuid::new_v4(),
        );
        world.add_entity_silent(near_raider.clone());
        world.add_entity_silent(far_raider.clone());
        world.add_entity_silent(boundary_raider.clone());
        world.add_entity_silent(villager.clone());

        assert!(ring_bell(pos, &world, Some(HorizontalFacing::East), None));
        assert!(bell.ringing.load());
        assert_eq!(bell.last_side_hit.load(), Some(HorizontalFacing::East));

        // Unknown event type must be rejected; ring event must succeed.
        assert!(!BellBlock.on_synced_block_event(OnSyncedBlockEventArgs {
            world: &world,
            block: &Block::BELL,
            position: &pos,
            r#type: 2,
            data: 0,
        }));

        world.flush_synced_block_events();
        assert!(bell.raiders_hear_bell());

        let villager_mob = villager.get_mob().ok_or("villager is not a mob")?;
        assert!(
            villager_mob
                .get_mob_entity()
                .brain_has_memory_value(types::HEARD_BELL_TIME.id())
        );

        // 5 ticks to begin resonation, then 41 ticks to reach 40 and apply Glowing.
        for _ in 0..46 {
            bell.tick(&world);
        }

        for raider in [&near_raider, &far_raider] {
            let living = raider.get_living_entity().ok_or("raider not living")?;
            let effect = living
                .get_effect(&StatusEffect::GLOWING)
                .ok_or("raider did not receive Glowing")?;
            assert_eq!(effect.duration, BellBlockEntity::HIGHLIGHT_RAIDERS_TICKS);
        }
        assert!(
            boundary_raider
                .get_living_entity()
                .ok_or("boundary raider not living")?
                .get_effect(&StatusEffect::GLOWING)
                .is_none(),
            "raider at exact 48.0 distance must be excluded"
        );

        world.level.shutdown().await;
        Ok(())
    }
}
