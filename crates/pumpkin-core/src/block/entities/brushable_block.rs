use std::sync::{Arc, Mutex, MutexGuard};

use pumpkin_data::attributes::Attributes;
use pumpkin_data::block_properties::SuspiciousSandLikeProperties;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::world::WorldEvent;
use pumpkin_data::{Block, BlockDirection, BlockId};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::identifier::Identifier;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::RandomImpl;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockFlags;

use super::BlockEntity;
use crate::block::blocks::brushable_block::TICK_DELAY;
use crate::entity::Entity;
use crate::entity::item::ItemEntity;
use crate::entity::player::Player;
use crate::entity::player::advancement::trigger::AdvancementTrigger;
use crate::world::World;
use crate::world::loot::{LootContextParameters, generate_loot_with_optional_seed};

const REQUIRED_BRUSHES_TO_BREAK: u8 = 10;
const BRUSH_RESET_TICKS: i64 = 40;
const BRUSH_COOLDOWN_TICKS: i64 = 10;
const RETRACTION_TICKS: i64 = 4;

#[derive(Default)]
struct BrushData {
    loot_table: Option<(String, i64)>,
    rolling_loot: bool,
    item: Option<ItemStack>,
    hit_direction: Option<BlockDirection>,
    count: u8,
    reset_at: i64,
    cooldown_end: i64,
}

impl BrushData {
    const fn completion_state(&self) -> u8 {
        match self.count {
            0 => 0,
            1..=2 => 1,
            3..=5 => 2,
            _ => 3,
        }
    }

    fn start_stroke(&mut self, now: i64, face: BlockDirection) -> bool {
        if self.rolling_loot {
            return false;
        }
        self.hit_direction.get_or_insert(face);
        self.reset_at = now + BRUSH_RESET_TICKS;
        if now < self.cooldown_end {
            return false;
        }
        self.cooldown_end = now + BRUSH_COOLDOWN_TICKS;
        true
    }

    const fn check_reset(&mut self, now: i64) {
        if self.rolling_loot {
            return;
        }
        if self.count != 0 && now >= self.reset_at {
            self.count = self.count.saturating_sub(2);
            self.reset_at = now + RETRACTION_TICKS;
        }
        if self.count == 0 {
            self.hit_direction = None;
            self.reset_at = 0;
            self.cooldown_end = 0;
        }
    }

    fn write_item(&self, nbt: &mut NbtCompound) {
        if let Some(item) = self.item.as_ref().and_then(ItemStack::to_nbt) {
            nbt.put_compound("item", item);
        }
    }
}

pub struct BrushableBlockBlockEntity {
    pub position: BlockPos,
    data: Mutex<BrushData>,
}

impl BrushableBlockBlockEntity {
    pub const ID: &'static str = "minecraft:brushable_block";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            data: Mutex::default(),
        }
    }

    fn data(&self) -> MutexGuard<'_, BrushData> {
        self.data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn game_time(world: &World) -> i64 {
        world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .query_gametime()
    }

    fn roll_loot(
        &self,
        world: &World,
        player: &Player,
        brush: &ItemStack,
        key: &str,
        seed: i64,
    ) -> Option<ItemStack> {
        let table = world.get_loot_table(key);
        player.trigger_advancement(AdvancementTrigger::PlayerGeneratesContainerLoot {
            loot_table_id: key.to_owned(),
        });
        let table = table?;
        let params = LootContextParameters {
            world: Some(world),
            position: Some(self.position.to_centered_f64()),
            this_entity: Some(player),
            tool: Some(brush.clone()),
            luck: player.living_entity.get_attribute_value(&Attributes::LUCK) as f32,
            ..Default::default()
        };
        let items = generate_loot_with_optional_seed(world, key, &table, seed, &params, false);
        if items.len() > 1 {
            tracing::warn!("Expected at most one item from {key}, got {}", items.len());
        }
        items.into_iter().next().filter(|item| !item.is_empty())
    }

    fn is_current(&self, world: &World) -> bool {
        world
            .get_live_block_entity(&self.position)
            .is_some_and(|entity| {
                entity
                    .as_any()
                    .downcast_ref::<Self>()
                    .is_some_and(|current| std::ptr::eq(self, current))
            })
    }

    pub(crate) fn brush(
        &self,
        world: &Arc<World>,
        player: &Player,
        face: BlockDirection,
        brush: &ItemStack,
    ) -> bool {
        let now = Self::game_time(world);
        let mut data = self.data();
        if !data.start_stroke(now, face) {
            return false;
        }
        // Saves must see the original table until the roll, including an empty one, is published.
        if let Some((key, seed)) = data.loot_table.clone() {
            data.rolling_loot = true;
            drop(data);
            let item = self.roll_loot(world, player, brush, &key, seed);
            let current = self.is_current(world);
            data = self.data();
            data.rolling_loot = false;
            if !current {
                return false;
            }
            data.item = item;
            data.loot_table = None;
        }
        let previous = data.completion_state();
        data.count += 1;
        let stage = data.completion_state();
        let complete = data.count >= REQUIRED_BRUSHES_TO_BREAK;
        drop(data);
        let block = world.get_block(&self.position);
        if !matches!(
            block.id,
            BlockId::SUSPICIOUS_SAND | BlockId::SUSPICIOUS_GRAVEL
        ) {
            return false;
        }
        if complete {
            self.drop_content(world);
            // Spawn listeners can change dusted without replacing the brushable entity.
            let state = world.get_block_state_id(&self.position);
            if state.to_block().id != block.id || !self.is_current(world) {
                return false;
            }
            world.sync_world_event(
                WorldEvent::ParticlesAndSoundBrushBlockComplete,
                self.position,
                i32::from(state.as_u16()),
            );
            let target = if block.id == BlockId::SUSPICIOUS_SAND {
                &Block::SAND
            } else {
                &Block::GRAVEL
            };
            return world
                .set_block_state_if(
                    &self.position,
                    target.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                    |current| current == state,
                )
                .is_some();
        }
        world.schedule_block_tick(block, self.position, TICK_DELAY, TickPriority::Normal);
        if previous != stage {
            self.set_dusted(world, block, stage);
        }
        false
    }

    pub(crate) fn check_reset(&self, world: &Arc<World>, block: &Block) {
        let now = Self::game_time(world);
        let mut data = self.data();
        let previous = data.completion_state();
        data.check_reset(now);
        let stage = data.completion_state();
        drop(data);
        if previous != stage {
            self.set_dusted(world, block, stage);
        }
        if stage != 0 {
            world.schedule_block_tick(block, self.position, TICK_DELAY, TickPriority::Normal);
        }
    }

    fn set_dusted(&self, world: &Arc<World>, block: &Block, stage: u8) {
        let state = world.get_block_state_id(&self.position);
        let mut props = SuspiciousSandLikeProperties::from_state_id(state);
        let Some(entity) = world.get_live_block_entity(&self.position) else {
            return;
        };
        if props.dusted == stage {
            // Reloading keeps the block state but resets the brush count.
            world.update_block_entity(&entity);
        } else {
            world.refresh_block_entity_nbt(&entity);
            props.dusted = stage;
            world.set_block_state(
                &self.position,
                props.to_state_id(block),
                BlockFlags::NOTIFY_ALL,
            );
        }
    }

    fn drop_content(&self, world: &Arc<World>) {
        let mut data = self.data();
        let Some(mut item) = data.item.take() else {
            return;
        };
        let face = data.hit_direction.unwrap_or(BlockDirection::Up);
        drop(data);
        let pos = self
            .position
            .offset(face.to_offset())
            .to_centered_f64()
            .add_raw(0., f64::from(EntityType::ITEM.dimension[1]) / 2., 0.);
        let entity = Entity::new(world.clone(), pos, &EntityType::ITEM);
        let count = world
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_bounded_i32(21)
            + 10;
        let stack = item.split(count as u8);
        if world.fire_item_spawn_event(&entity, &stack) {
            world.spawn_entity(Arc::new(ItemEntity::new_with_velocity(
                entity,
                stack,
                Vector3::default(),
                0,
            )));
        }
    }
}

impl BlockEntity for BrushableBlockBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        let mut data = BrushData::default();
        if let Some(key) = nbt
            .get_string("LootTable")
            .and_then(|key| Identifier::parse(key).ok())
        {
            data.loot_table = Some((
                key.to_string(),
                nbt.get_numeric_long("LootTableSeed").unwrap_or(0),
            ));
        } else {
            data.item = nbt
                .get_compound("item")
                .and_then(ItemStack::read_item_stack)
                .filter(|item| !item.is_empty());
        }
        data.hit_direction = nbt
            .get_numeric_byte("hit_direction")
            .and_then(|id| BlockDirection::by_index(usize::from(id.unsigned_abs())));
        Self {
            position,
            data: Mutex::new(data),
        }
    }

    fn has_loot_table(&self) -> bool {
        self.data().loot_table.is_some()
    }

    fn loot_table_key(&self) -> Option<String> {
        self.data().loot_table.as_ref().map(|(key, _)| key.clone())
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = self.data();
        if let Some((key, seed)) = &data.loot_table {
            nbt.put_string("LootTable", key.clone());
            if *seed != 0 {
                nbt.put_long("LootTableSeed", *seed);
            }
        } else {
            data.write_item(nbt);
        }
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        let data = self.data();
        if let Some(face) = data.hit_direction {
            nbt.put_byte("hit_direction", face.to_index() as i8);
        }
        data.write_item(&mut nbt);
        Some(nbt)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestServer;
    use pumpkin_data::item::Item;

    #[test]
    fn brushable_save_and_update_tags_are_distinct() -> Result<(), &'static str> {
        let mut tag = NbtCompound::new();
        tag.put_string(
            "LootTable",
            "minecraft:archaeology/trail_ruins_common".into(),
        );
        tag.put_long("LootTableSeed", -42);
        tag.put_compound(
            "item",
            ItemStack::new(1, &Item::EMERALD).to_nbt().ok_or("item")?,
        );
        tag.put_byte("hit_direction", -10);
        tag.put_int("hits", 3);
        let entity = BrushableBlockBlockEntity::from_nbt(&tag, BlockPos::new(0, 0, 0));
        let update = entity.chunk_data_nbt().ok_or("update")?;
        assert_eq!(update.get_byte("hit_direction"), Some(4));
        assert!(update.get("item").is_none());
        assert!(update.get("LootTable").is_none());
        let mut save = NbtCompound::new();
        entity.write_nbt(&mut save);
        assert_eq!(save.get_long("LootTableSeed"), Some(-42));
        assert_eq!(
            save.get_string("LootTable"),
            Some("minecraft:archaeology/trail_ruins_common")
        );
        for field in ["hits", "hit_direction", "item"] {
            assert!(save.get(field).is_none());
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn brush_gravel_retracts_without_rerolling_loot() -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::block::blocks::brushable_block::BrushableBlock;
        use crate::block::{BlockBehaviour, OnScheduledTickArgs};
        use crate::entity::ai::test_support;
        use pumpkin_world::chunk::ChunkData;

        let server = TestServer::new();
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Brusher")?;
        let pos = BlockPos::new(8, 65, 8);
        let block = &Block::SUSPICIOUS_GRAVEL;
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos.down(),
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
        let mut tag = NbtCompound::new();
        tag.put_string("LootTable", "minecraft:archaeology/trail_ruins_rare".into());
        tag.put_long("LootTableSeed", 1);
        assert_eq!(world.load_block_entity_nbt(pos, &tag), Some(true));
        let entity = world.get_block_entity(&pos).ok_or("missing gravel")?;
        let gravel = entity
            .as_any()
            .downcast_ref::<BrushableBlockBlockEntity>()
            .ok_or("wrong entity")?;
        let set_time = |time| {
            world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .load_from(0, time);
        };
        let brush = ItemStack::new(1, &Item::BRUSH);
        for tick in [0, 10, 20, 30, 40, 50, 60] {
            set_time(tick);
            assert!(!gravel.brush(&world, &player, BlockDirection::West, &brush));
        }
        let item = gravel.data().item.clone().ok_or("no loot")?;
        set_time(69);
        assert!(!gravel.brush(&world, &player, BlockDirection::East, &brush));
        for (tick, count, stage) in [
            (108, 7, 3),
            (110, 5, 2),
            (112, 5, 2),
            (114, 3, 2),
            (118, 1, 1),
            (122, 0, 0),
        ] {
            set_time(tick);
            BrushableBlock.on_scheduled_tick(OnScheduledTickArgs {
                world: &world,
                block,
                position: &pos,
                state_id: world.get_block_state_id(&pos),
            });
            let props = SuspiciousSandLikeProperties::from_state_id(world.get_block_state_id(&pos));
            let data = gravel.data();
            assert_eq!((data.count, props.dusted), (count, stage));
            assert_eq!(
                data.hit_direction,
                (count != 0).then_some(BlockDirection::West)
            );
        }
        for tick in (123..=213).step_by(10) {
            set_time(tick);
            assert_eq!(
                gravel.brush(&world, &player, BlockDirection::East, &brush),
                tick == 213
            );
        }
        assert_eq!(world.get_block(&pos).id, BlockId::GRAVEL);
        let drops = world.get_nearby_entities(Vector3::new(9.5, 65.625, 8.5), 0.1);
        let drop = drops
            .values()
            .next()
            .and_then(|drop| drop.get_item_entity())
            .ok_or("no item on east face")?;
        assert!(
            drop.get_item_stack()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .are_items_and_components_equal(&item)
        );
        Ok(())
    }
}
