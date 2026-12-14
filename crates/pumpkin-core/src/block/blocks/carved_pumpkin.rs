use std::sync::Arc;

use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockStateId,
    block_properties::WallTorchLikeProperties,
    block_transformer::get_unwaxed,
    entity::EntityType,
    tag::{self, Taggable},
    world::WorldEvent,
};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_world::world::BlockFlags;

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
        origin: &BlockPos,
        rows: &'static [&'static str],
        cell_matches: impl Fn(u8, &BlockPos) -> bool,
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
                            let pattern = SummonPattern {
                                rows,
                                origin: test_pos,
                                forwards,
                                up,
                            };
                            let matched = rows.iter().enumerate().all(|(down, row)| {
                                row.bytes().enumerate().all(|(right, cell)| {
                                    cell_matches(
                                        cell,
                                        &pattern.block_pos(right as i32, down as i32),
                                    )
                                })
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

    fn cells(&self) -> impl Iterator<Item = BlockPos> + '_ {
        let width = self.rows[0].len() as i32;
        (0..width).flat_map(move |x| (0..self.rows.len() as i32).map(move |y| self.block_pos(x, y)))
    }

    pub(super) fn spawn(
        &self,
        world: &Arc<World>,
        entity: Arc<dyn EntityBase>,
        range: f64,
    ) -> bool {
        let bounds = entity.get_entity().bounding_box.load().expand_all(range);
        let kind = entity.get_entity().entity_type;
        let cells: Vec<_> = self
            .cells()
            .map(|pos| (pos, world.get_block_state_id(&pos)))
            .collect();
        if !world.spawn_entity_with(entity, || {
            // A spawn listener may have replaced part of the structure.
            if cells
                .iter()
                .any(|(pos, state)| world.get_block_state_id_if_loaded(pos) != Some(*state))
            {
                return false;
            }
            for (pos, state) in &cells {
                world.set_block_state(
                    pos,
                    Block::AIR.default_state.id,
                    BlockFlags::NOTIFY_LISTENERS,
                );
                world.sync_world_event(
                    WorldEvent::ParticlesAndSoundDestroyBlock,
                    *pos,
                    i32::from(state.as_u16()),
                );
            }
            true
        }) {
            return false;
        }

        let entity_type = format!("minecraft:{}", kind.resource_name);
        for player in world.get_players_at_box(&bounds) {
            player.trigger_advancement(
                crate::entity::player::advancement::trigger::AdvancementTrigger::SummonedEntity {
                    entity_type: entity_type.clone(),
                },
            );
        }
        for (pos, _) in &cells {
            world.update_neighbors(pos, None);
        }
        true
    }
}

fn cell_matches(cell: u8, world: &World, pos: &BlockPos, entity_type: &EntityType) -> bool {
    match cell {
        b'^' => {
            let block = world.get_block(pos);
            block == &Block::CARVED_PUMPKIN || block == &Block::JACK_O_LANTERN
        }
        b'#' if entity_type == &EntityType::SNOW_GOLEM => {
            world.get_block(pos) == &Block::SNOW_BLOCK
        }
        b'#' if entity_type == &EntityType::COPPER_GOLEM => {
            world.get_block(pos).has_tag(&tag::Block::MINECRAFT_COPPER)
        }
        b'#' => world.get_block(pos) == &Block::IRON_BLOCK,
        b'~' => world.get_block_state(pos).is_air(),
        _ => true,
    }
}

fn find_pattern(
    world: &World,
    origin: &BlockPos,
    entity_type: &'static EntityType,
    rows: &'static [&'static str],
) -> Option<SummonPattern> {
    SummonPattern::find(origin, rows, |cell, pos| {
        cell_matches(cell, world, pos, entity_type)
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
        let copper_pos = pattern.block_pos(0, 1);
        let pumpkin_state_id = world.get_block_state_id(&pumpkin_pos);
        let copper_block = world.get_block(&copper_pos);
        let facing = WallTorchLikeProperties::from_state_id(pumpkin_state_id).facing;
        let weather_state = weather_state_from_copper_block(copper_block);

        let golem = CopperGolemEntity::new(Entity::new(
            world.clone(),
            Vector3::default(),
            &EntityType::COPPER_GOLEM,
        ));
        let golem_entity: Arc<dyn EntityBase> = golem.clone();
        if spawn_golem_in_world(world, &pattern, &golem_entity, pumpkin_pos) {
            CopperChestBlock::place_from_copper_block(world, &copper_pos, copper_block, facing);
            golem.spawn(weather_state);
        }
    }
}

/// Clears the pattern and spawns `golem`, `false` when a plugin cancels the spawn.
fn spawn_golem_in_world(
    world: &Arc<World>,
    pattern: &SummonPattern,
    golem: &Arc<dyn EntityBase>,
    spawn_pos: BlockPos,
) -> bool {
    let entity = golem.get_entity();
    entity.set_pos(Vector3::new(
        f64::from(spawn_pos.0.x) + 0.5,
        f64::from(spawn_pos.0.y) + 0.05,
        f64::from(spawn_pos.0.z) + 0.5,
    ));
    pattern.spawn(world, golem.clone(), 5.0)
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
    use pumpkin_world::chunk::ChunkData;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
        let server = test_support::server(&folder).await?;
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
}
