use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use pumpkin_core::command::CommandSender;
use pumpkin_core::entity::player::Player;
use pumpkin_core::server::Server;
use pumpkin_core::world::{World, block_tick_extension};
use pumpkin_data::{Block, BlockId, BlockStateId};
use pumpkin_hybrid_compat::{Result, worldgen::filament::AreaExecute};
use pumpkin_util::math::{
    boundingbox::BoundingBox, position::BlockPos, vector2::Vector2, vector3::Vector3,
};
use pumpkin_world::chunk::ChunkData;

type Chunks = HashMap<Vector2<i32>, HashMap<BlockPos, AreaBlock>>;

struct AreaBlock {
    id: BlockId,
    visitors: HashMap<i32, Weak<Player>>,
}

impl AreaBlock {
    fn new(id: BlockId) -> Self {
        Self {
            id,
            visitors: HashMap::new(),
        }
    }
}

struct Areas {
    definitions: HashMap<BlockId, AreaExecute>,
    worlds: Mutex<HashMap<u128, Chunks>>,
}

pub(super) fn install(definitions: HashMap<BlockId, AreaExecute>) -> Result<()> {
    if !definitions.is_empty() {
        block_tick_extension::install(Box::new(Areas {
            definitions,
            worlds: Mutex::default(),
        }))?;
    }
    Ok(())
}

impl Areas {
    fn area_block(&self, state: BlockStateId) -> Option<BlockId> {
        if state.as_u16() < Block::vanilla_state_count() {
            return None;
        }
        let id = Block::from_state_id(state).id;
        self.definitions.contains_key(&id).then_some(id)
    }
}

impl block_tick_extension::BlockTickExtension for Areas {
    fn chunk_activated(&self, world: &World, chunk: &ChunkData) {
        let mut worlds = self
            .worlds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let chunks = worlds.entry(world.uuid.as_u128()).or_default();
        let coordinate = Vector2::new(chunk.x, chunk.z);
        let mut previous = chunks.remove(&coordinate).unwrap_or_default();
        let mut blocks = HashMap::new();
        let sections = chunk
            .section
            .block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (index, palette) in sections.iter().enumerate() {
            if !palette.contains_matching(|state| self.area_block(state).is_some()) {
                continue;
            }
            let min_y = chunk.section.min_y + index as i32 * 16;
            for y in 0..16 {
                for z in 0..16 {
                    for x in 0..16 {
                        if let Some(id) = self.area_block(palette.get(x, y, z)) {
                            let position = BlockPos::new(
                                chunk.x * 16 + x as i32,
                                min_y + y as i32,
                                chunk.z * 16 + z as i32,
                            );
                            let entry = previous
                                .remove(&position)
                                .filter(|entry| entry.id == id)
                                .unwrap_or_else(|| AreaBlock::new(id));
                            blocks.insert(position, entry);
                        }
                    }
                }
            }
        }
        if !blocks.is_empty() {
            chunks.insert(coordinate, blocks);
        }
    }

    fn block_changed(&self, world: &World, position: BlockPos, old: BlockId, new: BlockId) {
        if !self.definitions.contains_key(&old) && !self.definitions.contains_key(&new) {
            return;
        }
        let mut worlds = self
            .worlds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let chunks = worlds.entry(world.uuid.as_u128()).or_default();
        let coordinate = position.chunk_position();
        let blocks = chunks.entry(coordinate).or_default();
        match world
            .get_block_state_id_if_loaded(&position)
            .and_then(|state| self.area_block(state))
        {
            Some(id) => {
                let block = blocks.entry(position).or_insert_with(|| AreaBlock::new(id));
                if block.id != id {
                    *block = AreaBlock::new(id);
                }
            }
            None => {
                blocks.remove(&position);
            }
        }
        if blocks.is_empty() {
            chunks.remove(&coordinate);
        }
    }

    fn tick(&self, world: &Arc<World>, server: &Arc<Server>) {
        let age = world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age;
        let active = world
            .active_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mut jobs = Vec::new();
        {
            let mut worlds = self
                .worlds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(chunks) = worlds.get_mut(&world.uuid.as_u128()) else {
                return;
            };
            chunks.retain(|chunk, blocks| {
                !blocks.is_empty() && active.contains(chunk) && world.level.is_chunk_loaded(chunk)
            });
            for blocks in chunks.values_mut() {
                for (&position, block) in blocks {
                    let area = &self.definitions[&block.id];
                    if age % i64::from(area.interval) != 0 {
                        continue;
                    }
                    let min = position.0.to_f64();
                    let height = if area.ignore_height {
                        f64::from(world.dimension.height)
                    } else {
                        0.0
                    };
                    let bounds = BoundingBox::new(min, min + Vector3::new(1.0, 1.0, 1.0))
                        .expand_all(f64::from(area.radius))
                        .expand_towards(0.0, height, 0.0);
                    let enter = area
                        .enter_commands
                        .as_deref()
                        .unwrap_or(area.enter_command.as_slice());
                    let repeat = area
                        .repeat_commands
                        .as_deref()
                        .unwrap_or(area.repeat_command.as_slice());
                    let exit = area
                        .exit_commands
                        .as_deref()
                        .unwrap_or(area.exit_command.as_slice());
                    if enter.is_empty() && exit.is_empty() {
                        if !repeat.is_empty() {
                            jobs.extend(
                                world
                                    .get_players_at_box(&bounds)
                                    .into_iter()
                                    .filter(|player| !player.living_entity.is_dead_or_dying())
                                    .map(|player| (area, position, player, repeat)),
                            );
                        }
                        continue;
                    }
                    let mut previous = std::mem::take(&mut block.visitors);
                    for player in world.get_players_at_box(&bounds) {
                        if player.living_entity.is_dead_or_dying() {
                            continue;
                        }
                        let id = player.entity_id();
                        if previous.remove(&id).is_none() && !enter.is_empty() {
                            jobs.push((area, position, player.clone(), enter));
                        }
                        block.visitors.insert(id, Arc::downgrade(&player));
                        if !repeat.is_empty() {
                            jobs.push((area, position, player, repeat));
                        }
                    }
                    if !exit.is_empty() {
                        for player in previous.into_values().filter_map(|player| player.upgrade()) {
                            jobs.push((area, position, player, exit));
                        }
                    }
                }
            }
        }
        for (area, position, player, commands) in jobs {
            for command in commands {
                let mut source = CommandSender::Console.into_source(server);
                if area.console {
                    source = source.with_rotation(player.rotation().into());
                }
                let origin = if area.at_block {
                    position.to_centered_f64()
                } else {
                    player.position()
                };
                let command = if area.console {
                    command.clone()
                } else {
                    command
                        .replace("${player}", &player.gameprofile.name)
                        .replace("%player%", &player.gameprofile.name)
                };
                server.run_command(
                    source
                        .with_entity(player.clone())
                        .with_position(origin)
                        .with_silent(),
                    command,
                );
            }
        }
    }
}
