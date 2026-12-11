use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use pumpkin_core::command::CommandSender;
use pumpkin_core::entity::player::Player;
use pumpkin_core::net::ClientPlatform;
use pumpkin_core::server::Server;
use pumpkin_core::world::{
    World,
    block_tick_extension::{self, BlockChanges, BlockTickExtension},
};
use pumpkin_data::{Block, BlockId, BlockStateId, item::Item};
use pumpkin_hybrid_compat::{
    Result,
    worldgen::filament::{AreaExecute, Decoration},
};
use pumpkin_protocol::{
    VarInt,
    java::server::play::{SPlayerAction, Status},
};
use pumpkin_util::BlockDirection;
use pumpkin_util::math::{
    boundingbox::BoundingBox, position::BlockPos, vector2::Vector2, vector3::Vector3,
};
use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

use super::filament_decorations::Visuals;
use super::filament_footprint::{Part, replacement_after_break};

type Chunks = HashMap<Vector2<i32>, HashMap<BlockPos, AreaBlock>>;

struct AreaBlock {
    id: BlockId,
    visitors: HashMap<i32, Weak<Player>>,
    visuals: Option<Visuals>,
}

impl AreaBlock {
    fn new(id: BlockId) -> Self {
        Self {
            id,
            visitors: HashMap::new(),
            visuals: None,
        }
    }
}

struct Areas {
    definitions: HashMap<BlockId, AreaExecute>,
    decorations: HashMap<BlockId, (Decoration, &'static Item)>,
    worlds: Mutex<HashMap<u128, Chunks>>,
}

pub(super) fn install(
    definitions: HashMap<BlockId, AreaExecute>,
    decorations: HashMap<BlockId, (Decoration, &'static Item)>,
) -> Result<()> {
    if !definitions.is_empty() || !decorations.is_empty() {
        block_tick_extension::install(Box::new(Areas {
            definitions,
            decorations,
            worlds: Mutex::default(),
        }))?;
    }
    Ok(())
}

impl Areas {
    fn tracks(&self, id: BlockId) -> bool {
        self.definitions.contains_key(&id) || self.decorations.contains_key(&id)
    }

    fn area_block(&self, state: BlockStateId) -> Option<BlockId> {
        if state.as_u32() < u32::from(Block::vanilla_state_count()) {
            return None;
        }
        let id = Block::from_state_id(state).id;
        (self.tracks(id) && self.allows_block_entity(state)).then_some(id)
    }
}

fn inventory_root(
    decoration: &Decoration,
    world: &World,
    position: BlockPos,
    state: BlockStateId,
) -> Option<BlockPos> {
    let Some(footprint) = &decoration.footprint else {
        return Some(position);
    };
    let part = Part::new(footprint, position, state)?;
    let root = world.get_block_state_id_if_loaded(&part.root)?;
    part.matches(0, root).then_some(part.root)
}

impl BlockTickExtension for Areas {
    fn placement_group(
        &self,
        world: &World,
        position: BlockPos,
        state: BlockStateId,
    ) -> Option<BlockChanges> {
        let (decoration, _) = self.decorations.get(&state.to_block_id())?;
        let footprint = decoration.footprint.as_ref()?;
        Some(
            Part::new(footprint, position, state)
                .filter(|part| part.index == 0)
                .and_then(|part| part.placement(world))
                .unwrap_or_default(),
        )
    }

    fn allows_block_entity(&self, state: BlockStateId) -> bool {
        let Some((decoration, _)) = self.decorations.get(&state.to_block_id()) else {
            return true;
        };
        decoration.footprint.as_ref().is_none_or(|footprint| {
            Part::new(footprint, BlockPos::new(0, 0, 0), state).is_some_and(|part| part.index == 0)
        })
    }

    fn removal_group(
        &self,
        world: &World,
        position: BlockPos,
        state: BlockStateId,
    ) -> Option<BlockChanges> {
        let (decoration, _) = self.decorations.get(&state.to_block_id())?;
        let footprint = decoration.footprint.as_ref()?;
        Some(
            Part::new(footprint, position, state)
                .and_then(|part| part.removal(world, position, state))
                .unwrap_or_default(),
        )
    }

    fn use_block(&self, player: &Player, position: BlockPos, state: BlockStateId) -> Option<bool> {
        let (decoration, _) = self.decorations.get(&state.to_block_id())?;
        decoration.container.as_ref()?;
        let world = player.world();
        Some(
            inventory_root(decoration, &world, position, state).is_some_and(|root| {
                super::filament_containers::use_at(
                    player,
                    position,
                    root,
                    state.to_block(),
                    decoration.allow_adventure_mode,
                )
            }),
        )
    }

    fn automation_inventory(
        &self,
        world: &World,
        position: BlockPos,
        state: BlockStateId,
    ) -> Option<Arc<dyn pumpkin_inventory::Inventory>> {
        let (decoration, _) = self.decorations.get(&state.to_block_id())?;
        if !decoration.container.as_ref()?.hopper_dropper_support {
            return None;
        }
        let root = inventory_root(decoration, world, position, state)?;
        world.get_block_entity(&root)?.get_container()
    }

    fn allows_placement(&self, id: BlockId, face: BlockDirection) -> bool {
        self.decorations
            .get(&id)
            .is_none_or(|(decoration, _)| match face {
                BlockDirection::Up => decoration.placement.floor,
                BlockDirection::Down => decoration.placement.ceiling,
                _ => decoration.placement.wall,
            })
    }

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
                            let entry = match previous.remove(&position) {
                                Some(entry) if entry.id == id => entry,
                                entry => {
                                    remove_visuals(world, entry);
                                    AreaBlock::new(id)
                                }
                            };
                            blocks.insert(position, entry);
                        }
                    }
                }
            }
        }
        for block in previous.into_values() {
            remove_visuals(world, Some(block));
        }
        if !blocks.is_empty() {
            chunks.insert(coordinate, blocks);
        }
    }

    fn block_changed(
        &self,
        world: &Arc<World>,
        position: BlockPos,
        old: BlockStateId,
        new: BlockStateId,
    ) {
        let old_block = old.to_block_id();
        let new_block = new.to_block_id();
        if !self.tracks(old_block) && !self.tracks(new_block) {
            return;
        }
        if let Some((decoration, _)) = self.decorations.get(&old_block)
            && let Some(footprint) = &decoration.footprint
            && let Some(part) = Part::new(footprint, position, old)
        {
            let changes: BlockChanges = part
                .members()
                .filter_map(|(index, member)| {
                    let state = world.get_block_state_id_if_loaded(&member)?;
                    (member != position && part.matches(index, state))
                        .then(|| (member, state, replacement_after_break(state)))
                })
                .collect();
            if !changes.is_empty() {
                let _ = world.replace_blocks_atomically(&changes, BlockFlags::NOTIFY_ALL);
            }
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
                    if let Some(visuals) = block.visuals.take() {
                        visuals.remove(world);
                    }
                    *block = AreaBlock::new(id);
                }
            }
            None => {
                remove_visuals(world, blocks.remove(&position));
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
        let mut breaks = Vec::new();
        {
            let mut worlds = self
                .worlds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(chunks) = worlds.get_mut(&world.uuid.as_u128()) else {
                return;
            };
            chunks.retain(|chunk, blocks| {
                let live = active.contains(chunk) && world.level.is_chunk_loaded(chunk);
                if !live {
                    for block in blocks.values_mut() {
                        if let Some(visuals) = block.visuals.take() {
                            visuals.remove(world);
                        }
                    }
                }
                !blocks.is_empty() && live
            });
            for blocks in chunks.values_mut() {
                for (&position, block) in blocks {
                    if let Some((decoration, item)) = self.decorations.get(&block.id)
                        && let Some(state) = world.get_block_state_id_if_loaded(&position)
                        && Block::from_state_id(state).id == block.id
                    {
                        if block.visuals.as_ref().is_none_or(|current| {
                            current.state != state
                                || current
                                    .hitbox
                                    .as_ref()
                                    .is_some_and(|hitbox| hitbox.entity.is_removed())
                        }) {
                            if let Some(visuals) = block.visuals.take() {
                                visuals.remove(world);
                            }
                            block.visuals =
                                Some(Visuals::spawn(world, position, state, decoration, item));
                        }
                        if let Some(hitbox) = block
                            .visuals
                            .as_ref()
                            .and_then(|visuals| visuals.hitbox.as_ref())
                            && let Some(attack) = hitbox
                                .attack
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .take()
                            && let Some(player) = world.get_player_by_uuid(attack.player)
                        {
                            breaks.push((
                                position,
                                block.id,
                                player,
                                decoration.break_execute.as_ref(),
                            ));
                        }
                    }
                    let Some(area) = self.definitions.get(&block.id) else {
                        continue;
                    };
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
        for (position, id, player, behaviour) in breaks {
            let ClientPlatform::Java(client) = player.client.as_ref() else {
                continue;
            };
            if world.get_block(&position).id != id {
                continue;
            }
            client.handle_player_action(
                &player,
                &SPlayerAction {
                    status: VarInt(Status::StartedDigging as i32),
                    position,
                    face: BlockDirection::Up as u8,
                    sequence: VarInt(0),
                },
                server,
            );
            if world.get_block(&position).id != id
                && let Some(behaviour) = behaviour
            {
                dispatch(
                    server,
                    &player,
                    position,
                    behaviour.at_block,
                    behaviour.console,
                    &behaviour.command,
                );
            }
        }
        for (area, position, player, commands) in jobs {
            for command in commands {
                dispatch(
                    server,
                    &player,
                    position,
                    area.at_block,
                    area.console,
                    command,
                );
            }
        }
    }
}

fn remove_visuals(world: &World, block: Option<AreaBlock>) {
    if let Some(visuals) = block.and_then(|block| block.visuals) {
        visuals.remove(world);
    }
}

fn dispatch(
    server: &Arc<Server>,
    player: &Arc<Player>,
    position: BlockPos,
    at_block: bool,
    console: bool,
    command: &str,
) {
    let mut source = CommandSender::Console.into_source(server);
    if console {
        source = source.with_rotation(player.rotation().into());
    }
    let origin = if at_block {
        position.to_centered_f64()
    } else {
        player.position()
    };
    let command = if console {
        command.to_owned()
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
