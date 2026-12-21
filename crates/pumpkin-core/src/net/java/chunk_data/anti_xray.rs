use crate::net::java::JavaClient;
use crate::server::Server;
use arc_swap::ArcSwap;
use bitflags::bitflags;
use bytes::Bytes;
use dashmap::DashMap;
use pumpkin_config::world::AntiXrayConfig;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::{Block, BlockId, BlockStateId};
use pumpkin_protocol::ser::WritingError;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_world::chunk::{
    ChunkData,
    palette::{BlockPalette, NetworkSerialization},
};
use pumpkin_world::level::SyncChunk;
use rustc_hash::FxBuildHasher;
use std::num::NonZeroU32;
use std::sync::{Arc, LazyLock, OnceLock, Weak};
use tracing::warn;

pub const BYPASS_PERMISSION: &str = "paper.antixray.bypass";
const SIDE: usize = BlockPalette::SIZE;
const LAST: usize = SIDE - 1;

pub(super) type LoadedChunks = DashMap<Vector2<i32>, SyncChunk, FxBuildHasher>;

bitflags! {
    #[derive(Clone, Copy, Default)]
    struct State: u8 {
        const SOLID = 1;
        const TARGET = 2;
    }
}

// Solidity is shared across dimensions and command edits. Lava is applied per rule set.
static BASE_STATES: LazyLock<Box<[State]>> = LazyLock::new(|| {
    (0..BlockStateId::COUNT)
        .filter_map(BlockStateId::new)
        .map(|id| {
            let solid = id.to_state().is_solid_block()
                && !matches!(
                    id.to_block_id(),
                    BlockId::SPAWNER
                        | BlockId::BARRIER
                        | BlockId::SHULKER_BOX
                        | BlockId::SLIME_BLOCK
                        | BlockId::MANGROVE_ROOTS
                );
            if solid { State::SOLID } else { State::empty() }
        })
        .collect()
});

enum Engine {
    Hide(Option<BlockStateId>),
    Obfuscate(Box<[BlockStateId]>),
}

/// A single published view keeps the runtime settings and their packet cache together.
pub struct AntiXraySettings {
    pub(crate) config: AntiXrayConfig,
    pub(crate) rules: Option<Arc<AntiXray>>,
}

impl AntiXraySettings {
    pub(crate) fn for_world(server: &Weak<Server>, dimension: &Dimension) -> ArcSwap<Self> {
        let mut config = server
            .upgrade()
            .map_or_else(AntiXrayConfig::default, |server| {
                server
                    .advanced_config
                    .world
                    .anti_xray
                    .for_dimension(dimension.minecraft_name)
            });
        Self::normalize(&mut config);
        ArcSwap::from_pointee(Self::new(config, dimension))
    }

    pub(crate) fn normalize(config: &mut AntiXrayConfig) {
        config.max_block_height = AntiXray::normalized_height(config.max_block_height);
        config.update_radius = config.update_radius.clamp(0, AntiXray::MAX_UPDATE_RADIUS);
    }

    pub(crate) fn new(config: AntiXrayConfig, dimension: &Dimension) -> Self {
        let rules = AntiXray::new(&config, dimension).map(Arc::new);
        Self { config, rules }
    }

    pub(crate) fn same_rules(&self, other: &Self) -> bool {
        self.rules.as_ref().map(Arc::as_ptr) == other.rules.as_ref().map(Arc::as_ptr)
    }
}

pub struct MaskedChunk {
    source: Weak<ChunkData>,
    payload: OnceLock<Option<Bytes>>,
}

pub struct AntiXray {
    // Only protected payloads. Bypass recipients use the world's original cache.
    pub(crate) encoded_chunks: DashMap<Vector2<i32>, Arc<MaskedChunk>, FxBuildHasher>,
    pub(crate) max_block_height: i32,
    pub(crate) update_radius: i32,
    use_permission: bool,
    states: Box<[State]>,
    engine: Engine,
}

impl AntiXray {
    pub(crate) const MAX_UPDATE_RADIUS: i32 = 2;

    pub(crate) const fn normalized_height(y: i32) -> i32 {
        y & !(LAST as i32)
    }

    pub(crate) fn new(config: &AntiXrayConfig, dimension: &Dimension) -> Option<Self> {
        if !config.enabled {
            return None;
        }

        let mut states = BASE_STATES.clone();
        if config.lava_obscures {
            states[usize::from(Block::LAVA.default_state.id.as_u16())].insert(State::SOLID);
        }
        let mut add_target = |block: &Block| {
            if !block.default_state.is_air() {
                for state in block.states {
                    states[usize::from(state.id.as_u16())].insert(State::TARGET);
                }
            }
        };
        let hidden = configured_blocks(&config.hidden_blocks);
        let engine = if config.engine_mode == AntiXrayConfig::OBFUSCATE {
            for block in configured_blocks(&config.replacement_blocks) {
                add_target(block);
            }
            // Keep duplicates as weights. Air can be a decoy but is never a target.
            let mut choices = Vec::new();
            for block in hidden.filter(|block| !block.has_block_entity()) {
                add_target(block);
                choices.push(block.default_state.id);
            }
            if choices.is_empty() {
                choices.push(Block::DIAMOND_ORE.default_state.id);
            }
            Engine::Obfuscate(choices.into_boxed_slice())
        } else {
            for block in hidden {
                add_target(block);
            }
            Engine::Hide(if dimension.id == Dimension::THE_NETHER.id {
                Some(Block::NETHERRACK.default_state.id)
            } else if dimension.id == Dimension::THE_END.id {
                Some(Block::END_STONE.default_state.id)
            } else {
                None
            })
        };
        if !states.iter().any(|state| state.contains(State::TARGET)) {
            return None;
        }

        Some(Self {
            encoded_chunks: DashMap::default(),
            max_block_height: config.max_block_height,
            update_radius: config.update_radius,
            use_permission: config.use_permission,
            states,
            engine,
        })
    }

    pub(crate) fn encode_once(
        &self,
        chunk: &SyncChunk,
        encode: impl FnOnce() -> Option<Bytes>,
    ) -> Option<Bytes> {
        let new_slot = || {
            Arc::new(MaskedChunk {
                source: Arc::downgrade(chunk),
                payload: OnceLock::new(),
            })
        };
        let slot = {
            let mut entry = self
                .encoded_chunks
                .entry(Vector2::new(chunk.x, chunk.z))
                .or_insert_with(new_slot);
            if entry.source.as_ptr() != Arc::as_ptr(chunk) {
                *entry = new_slot();
            }
            Arc::clone(&entry)
        };
        // Release the shard before taking any chunk locks. Workers share the
        // masked packet or the failure until the tick ends, never a raw fallback.
        slot.payload.get_or_init(encode).clone()
    }

    pub(crate) fn should_modify(&self, client: &JavaClient, server: &Server) -> bool {
        !self.use_permission
            || !client
                .player
                .load_full()
                .as_ref()
                .as_ref()
                .is_some_and(|player| player.has_permission(server, BYPASS_PERMISSION))
    }

    pub(crate) fn is_solid(&self, id: BlockStateId) -> bool {
        self.states[usize::from(id.as_u16())].contains(State::SOLID)
    }

    pub(crate) fn is_target(&self, id: BlockStateId) -> bool {
        self.states[usize::from(id.as_u16())].contains(State::TARGET)
    }
}

fn configured_blocks(names: &[String]) -> impl Iterator<Item = &'static Block> {
    names.iter().filter_map(|name| {
        let block = Block::from_name(name);
        if block.is_none() {
            warn!("Unknown Anti-Xray block {name}");
        }
        block
    })
}

// Paper's per-packet xorshift32 and unsigned multiply-high selection.
fn random_cover(state: &mut u32, choices: &[BlockStateId]) -> BlockStateId {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    choices[((u64::from(*state) * choices.len() as u64) >> u32::BITS) as usize]
}

#[derive(Clone, Default)]
struct SectionMask {
    west: [u16; SIDE],
    east: [u16; SIDE],
    north: [u16; SIDE],
    south: [u16; SIDE],
    hidden: [[u16; SIDE]; SIDE],
}

impl SectionMask {
    fn find_hidden(&mut self, rules: &AntiXray, palettes: &[BlockPalette], index: usize) -> bool {
        // One bit per X. Dense replacement lists would otherwise read six
        // neighbors for almost every block. The two extra layers span sections.
        let mut solid = [[0u16; SIDE]; SIDE + 2];
        let palette = &palettes[index];
        if let BlockPalette::Homogeneous(id) = palette {
            // The caller already excluded homogeneous non-targets.
            self.hidden.fill([u16::MAX; SIDE]);
            if rules.is_solid(*id) {
                solid[1..=SIDE].fill([u16::MAX; SIDE]);
            }
        } else {
            for (y, hidden) in self.hidden.iter_mut().enumerate() {
                for (z, row) in hidden.iter_mut().enumerate() {
                    let mut targets = 0;
                    for x in 0..SIDE {
                        let id = palette.get(x, y, z);
                        let state = rules.states[usize::from(id.as_u16())];
                        solid[y + 1][z] |= u16::from(state.contains(State::SOLID)) << x;
                        targets |= u16::from(state.contains(State::TARGET)) << x;
                    }
                    *row = targets;
                }
            }
        }
        for (layer, adjacent, y) in [
            (0, index.checked_sub(1).map(|i| &palettes[i]), LAST),
            (SIDE + 1, palettes.get(index + 1), 0),
        ] {
            let Some(palette) = adjacent else { continue };
            if let BlockPalette::Homogeneous(id) = palette {
                if rules.is_solid(*id) {
                    solid[layer].fill(u16::MAX);
                }
            } else {
                for (z, row) in solid[layer].iter_mut().enumerate() {
                    for x in 0..SIDE {
                        *row |= u16::from(rules.is_solid(palette.get(x, y, z))) << x;
                    }
                }
            }
        }
        let mut any = 0;
        for (y, hidden) in self.hidden.iter_mut().enumerate() {
            let layer = &solid[y + 1];
            for (z, row) in hidden.iter_mut().enumerate() {
                if *row == 0 {
                    continue;
                }
                let west = (layer[z] << 1) | ((self.west[y] >> z) & 1);
                let east = (layer[z] >> 1) | ((self.east[y] >> z) << LAST);
                let north = if z == 0 { self.north[y] } else { layer[z - 1] };
                let south = if z == LAST {
                    self.south[y]
                } else {
                    layer[z + 1]
                };
                *row &= west & east & north & south & solid[y][z] & solid[y + 2][z];
                any |= *row;
            }
        }
        any != 0
    }
}

pub(super) struct ChunkMask<'a> {
    rules: &'a AntiXray,
    min_y: i32,
    sections: Vec<SectionMask>,
    random_state: u32,
}

impl<'a> ChunkMask<'a> {
    pub(super) fn new(
        rules: &'a AntiXray,
        chunk: &ChunkData,
        loaded: &LoadedChunks,
    ) -> Result<Self, WritingError> {
        let min_y = chunk.section.min_y;
        let count = rules.max_block_height.saturating_sub(min_y).max(0) as usize / SIDE;
        let mut sections = vec![SectionMask::default(); count.min(chunk.section.count)];

        // Copy just the touching faces. Release each map guard and read lock before
        // taking the next one, including the center chunk's lock in the packet writer.
        for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            let pos = Vector2::new(chunk.x + dx, chunk.z + dz);
            let Some(neighbor) = loaded.get(&pos).map(|entry| entry.value().clone()) else {
                continue;
            };
            let palettes = neighbor.section.block_sections.read().map_err(|_| {
                WritingError::Message("neighbor block_sections read lock poisoned".into())
            })?;
            for (section, palette) in sections.iter_mut().zip(palettes.iter()) {
                let face = match (dx, dz) {
                    (-1, _) => &mut section.west,
                    (1, _) => &mut section.east,
                    (_, -1) => &mut section.north,
                    _ => &mut section.south,
                };
                if let BlockPalette::Homogeneous(id) = palette {
                    if rules.is_solid(*id) {
                        face.fill(u16::MAX);
                    }
                    continue;
                }
                for (y, row) in face.iter_mut().enumerate() {
                    for i in 0..SIDE {
                        let (x, z) = match (dx, dz) {
                            (-1, _) => (LAST, i),
                            (1, _) => (0, i),
                            (_, -1) => (i, LAST),
                            _ => (i, 0),
                        };
                        *row |= u16::from(rules.is_solid(palette.get(x, y, z))) << i;
                    }
                }
            }
        }
        let random_state = match &rules.engine {
            Engine::Obfuscate(choices) if choices.len() > 1 => rand::random::<NonZeroU32>().get(),
            _ => 0,
        };
        Ok(Self {
            rules,
            min_y,
            sections,
            random_state,
        })
    }

    pub(super) fn project(
        &mut self,
        palettes: &[BlockPalette],
        index: usize,
    ) -> Option<NetworkSerialization<u16>> {
        let mask = self.sections.get_mut(index)?;
        let rules = self.rules;
        let palette = &palettes[index];
        let bottom = self.min_y + (index * SIDE) as i32;
        let cover;
        let choices: &[BlockStateId] = match &rules.engine {
            Engine::Hide(state) => {
                cover = state.unwrap_or(if bottom < 0 {
                    Block::DEEPSLATE.default_state.id
                } else {
                    Block::STONE.default_state.id
                });
                std::slice::from_ref(&cover)
            }
            Engine::Obfuscate(choices) => choices,
        };
        let fixed = (choices.len() == 1).then_some(choices[0]);
        if !palette.contains_matching(|id| Some(id) != fixed && rules.is_target(id)) {
            return None;
        }

        if !mask.find_hidden(rules, palettes, index) {
            return None;
        }
        Some(BlockPalette::network_from_fn(|x, y, z| {
            if mask.hidden[y][z] & (1 << x) != 0 {
                fixed.unwrap_or_else(|| random_cover(&mut self.random_state, choices))
            } else {
                palette.get(x, y, z)
            }
        }))
    }

    pub(super) fn hides(&self, pos: &BlockPos) -> bool {
        let y = pos.0.y.wrapping_sub(self.min_y) as usize;
        self.sections.get(y / SIDE).is_some_and(|section| {
            section.hidden[y & LAST][pos.0.z as usize & LAST] & (1 << (pos.0.x as usize & LAST))
                != 0
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_world::chunk::palette::NetworkPalette;

    fn unpack(network: NetworkSerialization<u16>) -> BlockPalette {
        match network.palette {
            NetworkPalette::Single(id) => BlockPalette::Homogeneous(BlockStateId::new(id).unwrap()),
            NetworkPalette::Indirect(ids) => {
                let states = ids
                    .iter()
                    .map(|&id| BlockStateId::new(id).unwrap())
                    .collect::<Vec<_>>();
                BlockPalette::from_palette_and_packed_data(
                    &states,
                    &network.packed_data,
                    network.bits_per_entry,
                )
            }
            NetworkPalette::Direct => panic!("unexpected direct palette for a small projection"),
        }
    }

    #[test]
    fn anti_xray_obfuscates_each_enclosed_target_with_weighted_non_entity_blocks() {
        let rules = AntiXray::new(
            &AntiXrayConfig {
                enabled: true,
                engine_mode: AntiXrayConfig::OBFUSCATE,
                hidden_blocks: ["diamond_ore", "diamond_ore", "gold_ore", "chest", "air"]
                    .map(String::from)
                    .into(),
                replacement_blocks: ["stone", "ender_chest", "air"].map(String::from).into(),
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )
        .unwrap();
        let center = ChunkData::empty(0, 0);
        let mut mask = ChunkMask::new(&rules, &center, &LoadedChunks::default()).unwrap();
        mask.random_state = 0x1234_5678;
        let stone = Block::STONE.default_state.id;
        let diamond = Block::DIAMOND_ORE.default_state.id;
        let gold = Block::GOLD_ORE.default_state.id;
        let air = Block::AIR.default_state.id;
        let chest = Block::CHEST.default_state.id;
        let ender_chest = Block::ENDER_CHEST.default_state.id;
        let mut source = BlockPalette::Homogeneous(stone);
        source.set(1, 1, 1, diamond);
        source.set(8, 4, 5, chest);
        source.set(8, 8, 5, ender_chest);
        source.set(8, 12, 5, air);
        let projected = unpack(mask.project(&[source], 0).unwrap());
        // First eight replacements in Paper's xorshift32 sequence for this seed.
        assert_eq!(
            std::array::from_fn(|i| projected.get(i + 1, 1, 1)),
            [gold, diamond, diamond, gold, diamond, diamond, gold, air],
        );
        assert_eq!(projected.get(8, 4, 5), chest);
        assert_ne!(projected.get(8, 8, 5), ender_chest);
        assert_eq!(projected.get(8, 12, 5), air);
        assert_eq!(projected.get(8, 12, 6), stone);
        assert!(!rules.is_target(air));
    }

    #[test]
    fn anti_xray_checks_chunk_and_section_edges_before_hiding() {
        let rules = AntiXray::new(
            &AntiXrayConfig {
                enabled: true,
                max_block_height: 15,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )
        .unwrap();
        let center = ChunkData::empty(0, 0);
        let loaded = LoadedChunks::default();
        let stone = Block::STONE.default_state.id;
        let ore = Block::DIAMOND_ORE.default_state.id;
        let below = (-center.section.min_y) as usize / SIDE - 1;
        let mut sections = center.section.block_sections.write().unwrap();
        sections[below] = BlockPalette::Homogeneous(stone);
        sections[below].set(LAST, LAST, 3, ore);
        sections[below + 1] = BlockPalette::Homogeneous(stone);
        sections[below + 1].set(1, 2, 3, ore);
        drop(sections);

        let projected = || {
            let mut mask = ChunkMask::new(&rules, &center, &loaded).unwrap();
            let sections = center.section.block_sections.read().unwrap();
            assert!(mask.project(&sections, below + 1).is_none());
            mask.project(&sections, below)
                .map(unpack)
                .as_ref()
                .unwrap_or(&sections[below])
                .get(LAST, LAST, 3)
        };
        assert_eq!(projected(), ore);
        let east = ChunkData::empty_sync(1, 0);
        east.section.set_block_absolute_y(0, -1, 3, stone);
        loaded.insert(Vector2::new(1, 0), east);
        assert_eq!(projected(), Block::DEEPSLATE.default_state.id);
        center
            .section
            .set_block_absolute_y(LAST, 0, 3, Block::AIR.default_state.id);
        assert_eq!(projected(), ore);
    }
}
