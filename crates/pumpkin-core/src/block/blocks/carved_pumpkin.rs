use std::sync::Arc;

use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockState, BlockStateId,
    block_properties::WallTorchLikeProperties,
    block_transformer::get_unwaxed,
    entity::EntityType,
    tag::{self, Taggable},
    world::WorldEvent,
};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::{
    block::{
        BlockBehaviour, BlockMetadata, OnPlaceArgs, PlacedArgs,
        blocks::{
            chests::CopperChestBlock,
            weathering_copper::{self, WeatherState},
        },
    },
    entity::{
        Entity, EntityBase,
        passive::{
            copper_golem::CopperGolemEntity, iron_golem::IronGolemEntity,
            snow_golem::SnowGolemEntity,
        },
    },
    world::World,
};

const SNOW_GOLEM_BASE: [&str; 3] = [" ", "#", "#"];
const SNOW_GOLEM_FULL: [&str; 3] = ["^", "#", "#"];
const IRON_GOLEM_BASE: [&str; 3] = ["~ ~", "###", "~#~"];
const IRON_GOLEM_FULL: [&str; 3] = ["~^~", "###", "~#~"];
const COPPER_GOLEM_BASE: [&str; 2] = [" ", "#"];
const COPPER_GOLEM_FULL: [&str; 2] = ["^", "#"];

pub(super) struct SummonPattern {
    rows: &'static [&'static str],
    origin: BlockPos,
    pub(super) forwards: BlockDirection,
    up: BlockDirection,
}

impl SummonPattern {
    pub(super) fn find(
        world: &World,
        origin: &BlockPos,
        rows: &'static [&'static str],
        cell_matches: impl Fn(u8, BlockStateId) -> bool,
    ) -> Option<Self> {
        let dist = rows.len().max(rows[0].len()) as i32;
        for z in 0..dist {
            for y in 0..dist {
                for x in 0..dist {
                    let test_pos = origin.offset(Vector3::new(x, y, z));
                    for forwards in BlockDirection::all() {
                        for up in BlockDirection::all() {
                            if up == forwards || up == forwards.opposite() {
                                continue;
                            }
                            let pattern = Self {
                                rows,
                                origin: test_pos,
                                forwards,
                                up,
                            };
                            let matched = pattern.cells().all(|(pos, cell)| {
                                cell == b' '
                                    || world
                                        .get_block_state_id_if_loaded(&pos)
                                        .is_some_and(|state| cell_matches(cell, state))
                            });
                            if matched {
                                return Some(pattern);
                            }
                        }
                    }
                }
            }
        }
        None
    }

    #[must_use]
    pub(super) fn block_pos(&self, right: i32, down: i32) -> BlockPos {
        let up = self.up.to_offset();
        let right_vector = self.forwards.to_offset().cross(&up);
        self.origin.offset(up * -down + right_vector * right)
    }

    /// Cells in vanilla `clearPatternBlocks` order: columns, then rows.
    fn cells(&self) -> impl Iterator<Item = (BlockPos, u8)> + '_ {
        let width = self.rows[0].len();
        (0..width).flat_map(move |right| {
            self.rows.iter().enumerate().map(move |(down, row)| {
                (
                    self.block_pos(right as i32, down as i32),
                    row.as_bytes()[right],
                )
            })
        })
    }

    fn consume(
        &self,
        world: &Arc<World>,
        cell_matches: &impl Fn(u8, BlockStateId) -> bool,
    ) -> Option<Vec<(BlockPos, BlockStateId)>> {
        let mut cells = Vec::with_capacity(self.rows.len() * self.rows[0].len());
        for (pos, cell) in self.cells() {
            let state = world.get_block_state_id_if_loaded(&pos)?;
            if !cell_matches(cell, state) {
                return None;
            }
            cells.push((pos, state));
        }
        world.clear_summon_blocks(&cells).then_some(cells)
    }

    pub(super) fn spawn(
        &self,
        world: &Arc<World>,
        entity: Arc<dyn EntityBase>,
        range: f64,
        cell_matches: impl Fn(u8, BlockStateId) -> bool,
    ) -> Option<Vec<(BlockPos, BlockStateId)>> {
        let bounds = entity.get_entity().bounding_box.load().expand_all(range);
        let kind = entity.get_entity().entity_type;
        let mut cleared = None;
        // Consuming after the spawn event also catches listeners that changed the structure.
        if !world.spawn_entity_with(entity, || {
            cleared = self.consume(world, &cell_matches);
            cleared.is_some()
        }) {
            return None;
        }
        let cleared = cleared?;
        for (pos, state) in &cleared {
            world.sync_world_event(
                WorldEvent::ParticlesAndSoundDestroyBlock,
                *pos,
                i32::from(state.as_u16()),
            );
        }

        let entity_type = format!("minecraft:{}", kind.resource_name);
        for player in world.get_players_at_box(&bounds) {
            player.trigger_advancement(
                crate::entity::player::advancement::trigger::AdvancementTrigger::SummonedEntity {
                    entity_type: entity_type.clone(),
                },
            );
        }
        for (pos, _) in &cleared {
            world.update_neighbors(pos, None);
        }
        Some(cleared)
    }
}

fn cell_matches(cell: u8, state: BlockStateId, entity_type: &EntityType) -> bool {
    let block = Block::from_state_id(state);
    match cell {
        b'^' => block == &Block::CARVED_PUMPKIN || block == &Block::JACK_O_LANTERN,
        b'#' if entity_type == &EntityType::SNOW_GOLEM => block == &Block::SNOW_BLOCK,
        b'#' if entity_type == &EntityType::COPPER_GOLEM => {
            block.has_tag(&tag::Block::MINECRAFT_COPPER)
        }
        b'#' => block == &Block::IRON_BLOCK,
        b'~' => BlockState::from_id(state).is_air(),
        _ => true,
    }
}

fn find_pattern(
    world: &World,
    origin: &BlockPos,
    entity_type: &'static EntityType,
    rows: &'static [&'static str],
) -> Option<SummonPattern> {
    SummonPattern::find(world, origin, rows, |cell, state| {
        cell_matches(cell, state, entity_type)
    })
}

#[must_use]
pub fn can_spawn_golem(world: &World, top_pos: &BlockPos) -> bool {
    find_pattern(world, top_pos, &EntityType::SNOW_GOLEM, &SNOW_GOLEM_BASE).is_some()
        || find_pattern(world, top_pos, &EntityType::IRON_GOLEM, &IRON_GOLEM_BASE).is_some()
        || find_pattern(
            world,
            top_pos,
            &EntityType::COPPER_GOLEM,
            &COPPER_GOLEM_BASE,
        )
        .is_some()
}

fn weather_state_from_copper_block(block: &'static Block) -> WeatherState {
    let unwaxed = get_unwaxed(block.id).map_or(block, BlockId::to_block);
    weathering_copper::get_weather_state(unwaxed).unwrap_or(WeatherState::Unaffected)
}

fn try_spawn_golem(world: &Arc<World>, top_pos: &BlockPos) {
    if let Some(pattern) = find_pattern(world, top_pos, &EntityType::SNOW_GOLEM, &SNOW_GOLEM_FULL) {
        let spawn_pos = pattern.block_pos(0, 2);
        let golem = SnowGolemEntity::new(Entity::new(
            world.clone(),
            Vector3::default(),
            &EntityType::SNOW_GOLEM,
        ));
        spawn_golem_in_world(world, &pattern, &(golem as Arc<dyn EntityBase>), spawn_pos);
        return;
    }
    if let Some(pattern) = find_pattern(world, top_pos, &EntityType::IRON_GOLEM, &IRON_GOLEM_FULL) {
        let spawn_pos = pattern.block_pos(1, 2);
        let golem = IronGolemEntity::new(Entity::new(
            world.clone(),
            Vector3::default(),
            &EntityType::IRON_GOLEM,
        ));
        golem.set_player_created(true);
        spawn_golem_in_world(world, &pattern, &(golem as Arc<dyn EntityBase>), spawn_pos);
        return;
    }
    if let Some(pattern) = find_pattern(
        world,
        top_pos,
        &EntityType::COPPER_GOLEM,
        &COPPER_GOLEM_FULL,
    ) {
        let pumpkin_pos = pattern.block_pos(0, 0);
        let golem = CopperGolemEntity::new(Entity::new(
            world.clone(),
            Vector3::default(),
            &EntityType::COPPER_GOLEM,
        ));
        let golem_entity: Arc<dyn EntityBase> = golem.clone();
        if let Some(cells) = spawn_golem_in_world(world, &pattern, &golem_entity, pumpkin_pos)
            && let [(_, pumpkin), (copper_pos, copper)] = cells.as_slice()
        {
            let facing = WallTorchLikeProperties::from_state_id(*pumpkin).facing;
            let copper_block = copper.to_block();
            CopperChestBlock::place_from_copper_block(world, copper_pos, copper_block, facing);
            golem.spawn(weather_state_from_copper_block(copper_block));
        }
    }
}

/// Returns the blocks consumed by a successful summon in pattern order.
fn spawn_golem_in_world(
    world: &Arc<World>,
    pattern: &SummonPattern,
    golem: &Arc<dyn EntityBase>,
    spawn_pos: BlockPos,
) -> Option<Vec<(BlockPos, BlockStateId)>> {
    let entity = golem.get_entity();
    entity.set_pos(Vector3::new(
        f64::from(spawn_pos.0.x) + 0.5,
        f64::from(spawn_pos.0.y) + 0.05,
        f64::from(spawn_pos.0.z) + 0.5,
    ));
    let entity_type = entity.entity_type;
    pattern.spawn(world, golem.clone(), 5.0, |cell, state| {
        cell_matches(cell, state, entity_type)
    })
}

pub struct CarvedPumpkinBlock;

impl BlockMetadata for CarvedPumpkinBlock {
    fn ids() -> Box<[BlockId]> {
        [BlockId::JACK_O_LANTERN, BlockId::CARVED_PUMPKIN].into()
    }
}

impl BlockBehaviour for CarvedPumpkinBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = WallTorchLikeProperties::default(args.block);
        props.facing = args
            .player
            .living_entity
            .entity
            .get_horizontal_facing()
            .opposite();
        props.to_state_id(args.block)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if Block::from_state_id(args.old_state_id) == args.block {
            return;
        }
        try_spawn_golem(args.world, args.position);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;
    use crate::plugin::{
        EventPriority, EventRwHandler, api::events::entity::entity_spawn::EntitySpawnEvent,
    };
    use crate::server::Server;
    use futures::future::BoxFuture;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::Difficulty;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Start from saved metadata so spawn generation cannot populate the empty arena.
    async fn summon_server(
        folder: &tempfile::TempDir,
    ) -> Result<Arc<Server>, pumpkin_world::world_info::WorldInfoError> {
        use pumpkin_util::world_seed::Seed;
        use pumpkin_world::world_info::{LevelData, WorldInfoWriter, anvil::AnvilLevelInfo};

        AnvilLevelInfo.write_world_info(&LevelData::default(Seed(0)), folder.path())?;
        test_support::server(folder).await
    }

    struct CancelSummon(AtomicUsize);

    impl EventRwHandler<EntitySpawnEvent> for CancelSummon {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.fetch_add(1, Ordering::Relaxed);
                event.cancelled = true;
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_summons_leave_the_structure_intact() -> Result<(), Box<dyn std::error::Error>>
    {
        let folder = tempfile::tempdir()?;
        let server = summon_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.set_difficulty(Difficulty::Normal);
        world.level.loaded_chunks.insert(
            BlockPos::new(8, 64, 8).chunk_position(),
            ChunkData::empty_sync(0, 0),
        );
        let listener = Arc::new(CancelSummon(AtomicUsize::new(0)));
        server
            .plugin_manager
            .register_blocking::<EntitySpawnEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );

        for (index, base) in [
            &Block::SNOW_BLOCK,
            &Block::IRON_BLOCK,
            &Block::COPPER_BLOCK,
            &Block::SOUL_SAND,
        ]
        .into_iter()
        .enumerate()
        {
            let z = 2 + index as i32 * 3;
            let head = BlockPos::new(8, 66, z);
            let mut blocks = vec![(BlockPos::new(8, 65, z), base)];
            if base != &Block::COPPER_BLOCK {
                blocks.push((BlockPos::new(8, 64, z), base));
            }
            if base == &Block::IRON_BLOCK || base == &Block::SOUL_SAND {
                for x in [7, 9] {
                    blocks.push((BlockPos::new(x, 65, z), base));
                }
            }
            if base == &Block::SOUL_SAND {
                for x in 7..=9 {
                    blocks.push((BlockPos::new(x, 66, z), &Block::WITHER_SKELETON_SKULL));
                }
            } else {
                blocks.push((head, &Block::CARVED_PUMPKIN));
            }
            for (pos, block) in &blocks {
                world.set_block_state(pos, block.default_state.id, BlockFlags::empty());
            }
            if base == &Block::SOUL_SAND {
                crate::block::blocks::wither_skull::check_spawn(&world, &head);
                assert!(world.get_block_entity(&head).is_some());
            }
            assert_eq!(listener.0.load(Ordering::Relaxed), index + 1);
            for (pos, block) in blocks {
                assert_eq!(world.get_block_state_id(&pos), block.default_state.id);
            }
        }
        assert!(world.entities.load().is_empty());
        server.shutdown().await;
        Ok(())
    }

    struct ReplaceOnSpawn(BlockPos, BlockStateId);

    impl EventRwHandler<EntitySpawnEvent> for ReplaceOnSpawn {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event
                    .world
                    .set_block_state(&self.0, self.1, BlockFlags::empty());
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn changed_summon_patterns_preserve_skulls_and_supports()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = summon_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.set_difficulty(Difficulty::Normal);
        let head = BlockPos::new(8, 66, 8);
        world
            .level
            .loaded_chunks
            .insert(head.chunk_position(), ChunkData::empty_sync(0, 0));
        let east = BlockPos::new(9, 65, 8);
        server
            .plugin_manager
            .register_blocking::<EntitySpawnEvent, _>(
                Arc::new(ReplaceOnSpawn(east, BlockStateId::AIR)),
                EventPriority::Normal,
                None,
            );

        let west = BlockPos::new(7, 65, 8);
        let torch = BlockPos::new(6, 65, 8);
        let mut props = WallTorchLikeProperties::default(&Block::WALL_TORCH);
        props.facing = pumpkin_data::block_properties::HorizontalFacing::West;
        let torch_state = props.to_state_id(&Block::WALL_TORCH);
        let place = |pos, state| world.set_block_state(&pos, state, BlockFlags::empty());
        for base in [&Block::IRON_BLOCK, &Block::SOUL_SAND] {
            for pos in [west, east, head.down(), head.down().down()] {
                place(pos, base.default_state.id);
            }
            if base == &Block::IRON_BLOCK {
                place(torch, torch_state);
                place(head, Block::CARVED_PUMPKIN.default_state.id);
                assert_eq!(world.get_block_state_id(&torch), torch_state);
            } else {
                for pos in [west.up(), head, east.up()] {
                    place(pos, Block::WITHER_SKELETON_SKULL.default_state.id);
                }
                let skull = world.get_block_entity(&west.up()).ok_or("missing skull")?;
                crate::block::blocks::wither_skull::check_spawn(&world, &head);
                assert!(
                    world
                        .get_block_entity(&west.up())
                        .is_some_and(|current| Arc::ptr_eq(&current, &skull))
                );
            }
            assert_eq!(world.get_block_state_id(&east), BlockStateId::AIR);
            assert_eq!(world.get_block_state_id(&west), base.default_state.id);
            assert!(world.entities.load().is_empty());
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn copper_summon_uses_replacement_copper() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = summon_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let base = BlockPos::new(8, 65, 8);
        world
            .level
            .loaded_chunks
            .insert(base.chunk_position(), ChunkData::empty_sync(0, 0));
        server
            .plugin_manager
            .register_blocking::<EntitySpawnEvent, _>(
                Arc::new(ReplaceOnSpawn(
                    base,
                    Block::OXIDIZED_COPPER.default_state.id,
                )),
                EventPriority::Normal,
                None,
            );
        world.set_block_state(
            &base,
            Block::COPPER_BLOCK.default_state.id,
            BlockFlags::empty(),
        );
        world.set_block_state(
            &base.up(),
            Block::CARVED_PUMPKIN.default_state.id,
            BlockFlags::empty(),
        );
        assert_eq!(world.get_block(&base), &Block::OXIDIZED_COPPER_CHEST);
        let entities = world.entities.load();
        let golem = entities
            .iter()
            .find_map(|entity| entity.cast_any().downcast_ref::<CopperGolemEntity>())
            .ok_or("missing copper golem")?;
        assert_eq!(golem.get_weather_state(), WeatherState::Oxidized);
        drop(entities);
        server.shutdown().await;
        Ok(())
    }
}
