use crate::net::chunk_sender::ChunkPacketCache;
use crate::net::java::JavaClient;
use crate::server::Server;
use arc_swap::ArcSwap;
use bitflags::bitflags;
use dashmap::DashMap;
use pumpkin_config::world::AntiXrayConfig;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::{Block, BlockDirection, BlockId, BlockStateId};
use pumpkin_protocol::ser::WritingError;
use pumpkin_util::encompassing_bits;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_util::random::xoroshiro128::mix_stafford_13;
use pumpkin_world::chunk::{
    ChunkData,
    palette::{BlockPalette, NetworkSerialization},
};
use pumpkin_world::level::SyncChunk;
use rustc_hash::FxBuildHasher;
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, LazyLock, TryLockError, Weak};
use tracing::warn;

pub const BYPASS_PERMISSION: &str = "paper.antixray.bypass";
const SIDE: usize = BlockPalette::SIZE;
const LAST: usize = SIDE - 1;

pub type LoadedChunks = DashMap<Vector2<i32>, SyncChunk, FxBuildHasher>;

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(crate) struct MissingFaces: u8 {
        const WEST = 1;
        const EAST = 2;
        const NORTH = 4;
        const SOUTH = 8;
    }
}

impl MissingFaces {
    pub(crate) const DIRECTIONS: [(Self, i32, i32); 4] = [
        (Self::WEST, -1, 0),
        (Self::EAST, 1, 0),
        (Self::NORTH, 0, -1),
        (Self::SOUTH, 0, 1),
    ];

    // Local (x, z) on this chunk and its touching neighbor.
    const fn coordinates(self, i: usize) -> ((usize, usize), (usize, usize)) {
        match self {
            Self::WEST => ((0, i), (LAST, i)),
            Self::EAST => ((LAST, i), (0, i)),
            Self::NORTH => ((i, 0), (i, LAST)),
            _ => ((i, LAST), (i, 0)),
        }
    }
}

/// Share the changed edge cells with the cached packet until delivery.
#[derive(Clone, Debug, Default)]
pub struct ChunkEdges {
    pub(crate) faces: MissingFaces,
    pub(crate) source: Weak<ChunkData>,
    sections: Option<Arc<[EdgeSection]>>,
}

#[derive(Clone, Debug)]
struct EdgeSection {
    index: usize,
    face: MissingFaces,
    rows: [u16; SIDE],
}

impl ChunkEdges {
    /// Only scan cells that changed on the wire. Read the real state at correction time.
    pub(crate) fn resolve(
        &mut self,
        rules: &AntiXray,
        chunk: &ChunkData,
        neighbor: &ChunkData,
        face: MissingFaces,
        budget: &mut usize,
        updates: &mut Vec<(BlockPos, BlockStateId)>,
    ) -> EdgeResult {
        let Some(sections) = &mut self.sections else {
            return EdgeResult::Resend;
        };
        let (inside, outside) = match (
            chunk.section.block_sections.try_read(),
            neighbor.section.block_sections.try_read(),
        ) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(TryLockError::WouldBlock), _) | (_, Err(TryLockError::WouldBlock)) => {
                return EdgeResult::Retry;
            }
            _ => return EdgeResult::Resend,
        };
        let start = updates.len();
        let mut next = None;
        for edge in sections.iter().filter(|edge| edge.face == face) {
            if *budget == 0 {
                next = Some(edge.index);
                break;
            }
            *budget -= 1;
            let (Some(source), Some(adjacent)) = (inside.get(edge.index), outside.get(edge.index))
            else {
                return EdgeResult::Resend;
            };
            if matches!(adjacent, BlockPalette::Homogeneous(id) if rules.is_solid(*id)) {
                continue;
            }
            for (y, &row) in edge.rows.iter().enumerate() {
                let mut bits = row;
                while bits != 0 {
                    let i = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let ((x, z), (nx, nz)) = face.coordinates(i);
                    if rules.is_solid(adjacent.get(nx, y, nz)) {
                        continue;
                    }
                    let id = source.get(x, y, z);
                    if !rules.is_target(id) {
                        continue;
                    }
                    // A block update alone cannot restore the full client block entity snapshot.
                    if id.to_block().has_block_entity() {
                        return EdgeResult::Resend;
                    }
                    updates.push((
                        BlockPos::new(
                            chunk.x * SIDE as i32 + x as i32,
                            chunk.section.min_y + (edge.index * SIDE + y) as i32,
                            chunk.z * SIDE as i32 + z as i32,
                        ),
                        id,
                    ));
                }
            }
        }
        drop(outside);
        drop(inside);
        if let Some(next) = next {
            for edge in Arc::make_mut(sections)
                .iter_mut()
                .take_while(|edge| edge.index < next)
            {
                edge.face.remove(face);
            }
        } else {
            self.faces.remove(face);
        }

        Self::clear_corners(
            sections,
            self.faces - face,
            chunk.section.min_y,
            &updates[start..],
        );
        if next.is_some() {
            EdgeResult::Retry
        } else {
            EdgeResult::Done
        }
    }

    // An exposed corner belongs to two faces, possibly resolved on different ticks.
    fn clear_corners(
        sections: &mut Arc<[EdgeSection]>,
        pending: MissingFaces,
        min_y: i32,
        updates: &[(BlockPos, BlockStateId)],
    ) {
        if pending.is_empty() {
            return;
        }
        for (pos, _) in updates {
            let x = pos.0.x as usize & LAST;
            let z = pos.0.z as usize & LAST;
            if !matches!(x, 0 | LAST) || !matches!(z, 0 | LAST) {
                continue;
            }
            let y = (pos.0.y - min_y) as usize;
            let first = sections.partition_point(|edge| edge.index < y / SIDE);
            for other in Arc::make_mut(sections)[first..]
                .iter_mut()
                .take_while(|edge| edge.index == y / SIDE)
                .filter(|edge| pending.intersects(edge.face))
            {
                let i = match (other.face, x, z) {
                    (MissingFaces::WEST, 0, _) | (MissingFaces::EAST, LAST, _) => z,
                    (MissingFaces::NORTH, _, 0) | (MissingFaces::SOUTH, _, LAST) => x,
                    _ => continue,
                };
                other.rows[y & LAST] &= !(1 << i);
            }
        }
    }
}

pub enum EdgeResult {
    Done,
    Retry,
    Resend,
}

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
    Obfuscate(Decoys),
    ObfuscateLayer(Decoys),
}

struct Decoys {
    // The fast path can use the weighted draw directly as a local palette index.
    indexed: bool,
    preserves_counts: bool,
    choices: Box<[BlockStateId]>,
    salt: RandomState,
}

impl Decoys {
    // The salt belongs to the rules, so cache eviction and player permissions cannot reroll a layer.
    fn layer_seed(&self, pos: BlockPos) -> u64 {
        self.salt.hash_one((pos.chunk_position(), pos.0.y))
    }

    fn index(&self, layer: u64, x: usize, z: usize) -> usize {
        let hash = mix_stafford_13(layer ^ (z * SIDE + x) as u64);
        let index = (u128::from(hash) * self.choices.len() as u128) >> u64::BITS;
        index as usize
    }

    fn block(&self, layer: u64, x: usize, z: usize) -> BlockStateId {
        self.choices[self.index(layer, x, z)]
    }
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

    /// The writer checks the negotiated parameters again after plugin transformations.
    pub(crate) fn frame_threshold(&self, server: &Server) -> Option<usize> {
        let compression = &server.advanced_config.networking.java.compression;
        (self.rules.is_some() && compression.enabled).then_some(compression.info.threshold as usize)
    }

    /// Bypass and disabled protection both use the world's unmodified packets.
    pub(crate) fn view_for(&self, client: &JavaClient, server: &Server) -> Option<&Arc<AntiXray>> {
        self.rules.as_ref().filter(|rules| {
            !rules.use_permission
                || !client
                    .player
                    .load()
                    .as_ref()
                    .as_ref()
                    .is_some_and(|player| player.has_permission(server, BYPASS_PERMISSION))
        })
    }
}

#[derive(Default)]
pub struct BlockFaces {
    pub(crate) open: u8,
    pub(crate) edges: u8,
    // A non-solid neighbor may itself be disguised as a solid block.
    pub(crate) protected: u8,
}

impl BlockFaces {
    pub(crate) fn check(&mut self, rules: &AntiXray, bit: u8, pos: BlockPos, id: BlockStateId) {
        if !rules.is_solid(id) {
            self.open |= bit;
            if rules.protects(pos, id) {
                self.protected |= bit;
            }
        }
    }
}

pub struct AntiXray {
    // Only protected payloads. Bypass recipients use the world's original cache.
    pub(crate) encoded_chunks: ChunkPacketCache,
    pub(crate) max_block_height: i32,
    pub(crate) update_radius: i32,
    pub(crate) use_permission: bool,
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
        let mut preserves_counts = true;
        let mut add_target = |block: &Block| {
            if !block.default_state.is_air() {
                for state in block.states {
                    preserves_counts &= !state.is_liquid() && !state.is_air();
                    states[usize::from(state.id.as_u16())].insert(State::TARGET);
                }
            }
        };
        let hidden = configured_blocks(&config.hidden_blocks);
        let engine = if matches!(
            config.engine_mode,
            AntiXrayConfig::OBFUSCATE | AntiXrayConfig::OBFUSCATE_LAYER
        ) {
            for block in configured_blocks(&config.replacement_blocks) {
                add_target(block);
            }
            // Keep duplicates as weights. Air can be a decoy but is never a target.
            let mut choices = Vec::new();
            for block in hidden {
                add_target(block);
                if !block.has_block_entity() {
                    choices.push(block.default_state.id);
                }
            }
            if choices.is_empty() {
                choices.push(Block::DIAMOND_ORE.default_state.id);
            }
            let indexed = config.engine_mode == AntiXrayConfig::OBFUSCATE
                && (2..=u64::BITS as usize).contains(&choices.len())
                && choices.iter().enumerate().all(|(i, id)| {
                    let state = id.to_state();
                    !state.is_air() && !state.is_liquid() && !choices[..i].contains(id)
                });
            let decoys = Decoys {
                indexed,
                preserves_counts,
                choices: choices.into_boxed_slice(),
                salt: RandomState::new(),
            };
            if config.engine_mode == AntiXrayConfig::OBFUSCATE_LAYER {
                Engine::ObfuscateLayer(decoys)
            } else {
                Engine::Obfuscate(decoys)
            }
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
            encoded_chunks: ChunkPacketCache::default(),
            max_block_height: config.max_block_height,
            update_radius: config.update_radius,
            use_permission: config.use_permission,
            states,
            engine,
        })
    }

    pub(crate) fn is_solid(&self, id: BlockStateId) -> bool {
        self.states[usize::from(id.as_u16())].contains(State::SOLID)
    }

    /// Invalidate cached masked packets whose shared horizontal face contains this block.
    pub(crate) fn invalidate_neighbor_packets(&self, position: BlockPos) {
        if position.0.y >= self.max_block_height {
            return;
        }
        let chunk = position.chunk_position();
        let relative = position.chunk_relative_position();
        let invalidate = |x, z| {
            self.encoded_chunks.invalidate(Vector2::new(x, z));
        };
        if relative.x == 0 {
            invalidate(chunk.x - 1, chunk.y);
        }
        if relative.x == LAST as i32 {
            invalidate(chunk.x + 1, chunk.y);
        }
        if relative.z == 0 {
            invalidate(chunk.x, chunk.y - 1);
        }
        if relative.z == LAST as i32 {
            invalidate(chunk.x, chunk.y + 1);
        }
    }

    pub(crate) fn palette_state(
        palettes: &[BlockPalette],
        min_y: i32,
        block: BlockPos,
    ) -> Option<BlockStateId> {
        let local = block.chunk_relative_position();
        let y = local.y.checked_sub(min_y)? as usize;
        let palette = palettes.get(y / BlockPalette::SIZE)?;
        Some(palette.get(local.x as usize, y % BlockPalette::SIZE, local.z as usize))
    }

    // Read all local faces under one palette guard. Resolve horizontal edges separately
    // so the world never waits for a second chunk while holding the first lock.
    pub(crate) fn local_faces(
        &self,
        palettes: &[BlockPalette],
        min_y: i32,
        block: BlockPos,
    ) -> BlockFaces {
        let chunk = block.chunk_position();
        let mut faces = BlockFaces::default();
        for face in BlockDirection::all() {
            let neighbor = block.offset(face.to_offset());
            let bit = 1 << face as u8;
            if neighbor.chunk_position() != chunk {
                faces.edges |= bit;
            } else if let Some(id) = Self::palette_state(palettes, min_y, neighbor) {
                faces.check(self, bit, neighbor, id);
            } else {
                faces.open |= bit;
            }
        }
        faces
    }

    pub(crate) fn cover(&self, pos: BlockPos) -> BlockStateId {
        match &self.engine {
            Engine::Hide(state) => state.unwrap_or(if pos.0.y < 0 {
                Block::DEEPSLATE.default_state.id
            } else {
                Block::STONE.default_state.id
            }),
            Engine::Obfuscate(decoys) => {
                let local = pos.chunk_relative_position();
                decoys.block(decoys.layer_seed(pos), local.x as usize, local.z as usize)
            }
            Engine::ObfuscateLayer(decoys) => {
                decoys.choices[(decoys.layer_seed(pos) % decoys.choices.len() as u64) as usize]
            }
        }
    }

    fn section_count(&self, chunk: &ChunkData) -> usize {
        let height = self
            .max_block_height
            .saturating_sub(chunk.section.min_y)
            .max(0);
        (height as usize / SIDE).min(chunk.section.count)
    }

    pub(crate) fn protects(&self, pos: BlockPos, id: BlockStateId) -> bool {
        pos.0.y < self.max_block_height && self.is_target(id)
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

pub(super) struct SectionBlocks {
    pub(super) non_air: u16,
    pub(super) liquid: u16,
    pub(super) palette: NetworkSerialization<u16>,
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
    fn project_blocks(
        &self,
        palette: &BlockPalette,
        mut cover: impl FnMut(usize, usize, usize) -> BlockStateId,
    ) -> SectionBlocks {
        let mut non_air = 0;
        let mut liquid = 0;
        let palette = BlockPalette::network_from_fn(|x, y, z| {
            let id = if self.hidden[y][z] & (1 << x) != 0 {
                cover(x, y, z)
            } else {
                palette.get(x, y, z)
            };
            let state = id.to_state();
            non_air += u16::from(!state.is_air());
            liquid += u16::from(state.is_liquid());
            id
        });
        SectionBlocks {
            non_air,
            liquid,
            palette,
        }
    }

    // Dense sections typically use every decoy. Keep their indices contiguous for zlib
    // and look up only the visible cells. Never put an unused real state in the palette.
    fn project_indexed(
        &self,
        source: &BlockPalette,
        decoys: &Decoys,
        seeds: &[u64; SIDE],
    ) -> Option<SectionBlocks> {
        // Bound the search for new visible states. Complex sections use the general encoder.
        let mut palette = [0u16; u64::BITS as usize];
        let mut len = decoys.choices.len();
        for (entry, id) in palette.iter_mut().zip(&decoys.choices) {
            *entry = id.as_u16();
        }
        let mut indices = [0u8; BlockPalette::VOLUME];
        let mut seen = 0u64;
        let mut visible = [0u8; u8::MAX as usize + 1];
        let mut non_air = source.non_air_block_count();
        let mut liquid = source.liquid_block_count();
        let (layers, _) = indices.as_chunks_mut::<{ SIDE * SIDE }>();
        for (y, layer) in layers.iter_mut().enumerate() {
            let (rows, _) = layer.as_chunks_mut::<SIDE>();
            for (z, row) in rows.iter_mut().enumerate() {
                let hidden = self.hidden[y][z];
                for (x, index) in row.iter_mut().enumerate() {
                    if hidden & (1 << x) != 0 {
                        let choice = decoys.index(seeds[y], x, z);
                        seen |= 1 << choice;
                        *index = choice as u8;
                        if !decoys.preserves_counts {
                            let state = source.get(x, y, z).to_state();
                            non_air += u16::from(state.is_air());
                            liquid = liquid.saturating_sub(u16::from(state.is_liquid()));
                        }
                    } else {
                        let id = source.get(x, y, z).as_u16();
                        let slot = &mut visible[usize::from(id as u8)];
                        if palette[usize::from(*slot)] != id {
                            *slot = if let Some(i) = palette[..len].iter().position(|&v| v == id) {
                                i as u8
                            } else {
                                *palette.get_mut(len)? = id;
                                len += 1;
                                (len - 1) as u8
                            };
                        }
                        *index = *slot;
                    }
                }
            }
        }
        if seen.count_ones() as usize != decoys.choices.len() {
            return None;
        }
        Some(SectionBlocks {
            non_air,
            liquid,
            palette: BlockPalette::network_from_indices(&palette[..len], &indices),
        })
    }

    fn record_edges(
        &self,
        palette: &BlockPalette,
        cover: impl Fn(usize, usize, usize) -> BlockStateId,
        index: usize,
        missing: MissingFaces,
        edges: &mut Vec<EdgeSection>,
    ) {
        for face in missing.iter() {
            let mut rows = [0u16; SIDE];
            for (y, row) in rows.iter_mut().enumerate() {
                for i in 0..SIDE {
                    let ((x, z), _) = face.coordinates(i);
                    if self.hidden[y][z] & (1 << x) != 0 && palette.get(x, y, z) != cover(x, y, z) {
                        *row |= 1 << i;
                    }
                }
            }
            if rows.iter().any(|&row| row != 0) {
                edges.push(EdgeSection { index, face, rows });
            }
        }
    }

    const fn face_mut(&mut self, direction: MissingFaces) -> &mut [u16; SIDE] {
        match direction {
            MissingFaces::WEST => &mut self.west,
            MissingFaces::EAST => &mut self.east,
            MissingFaces::NORTH => &mut self.north,
            _ => &mut self.south,
        }
    }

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
    origin: BlockPos,
    sections: Vec<SectionMask>,
    missing: MissingFaces,
    edges: Vec<EdgeSection>,
}

impl<'a> ChunkMask<'a> {
    pub(super) fn new(
        rules: &'a AntiXray,
        chunk: &ChunkData,
        loaded: &LoadedChunks,
    ) -> Result<Self, WritingError> {
        let min_y = chunk.section.min_y;
        let mut sections = vec![SectionMask::default(); rules.section_count(chunk)];

        // Copy just the touching faces. Release each map guard and read lock before
        // taking the next one, including the center chunk's lock in the packet writer.
        let mut missing = MissingFaces::empty();
        for (direction, dx, dz) in MissingFaces::DIRECTIONS {
            let pos = Vector2::new(chunk.x + dx, chunk.z + dz);
            let Some(neighbor) = loaded.get(&pos).map(|entry| entry.value().clone()) else {
                // An unpublished neighbor is not air. Never disclose a buried ore
                // in the first packet, even for the center sent ahead of a teleport.
                missing.insert(direction);
                for section in &mut sections {
                    section.face_mut(direction).fill(u16::MAX);
                }
                continue;
            };
            let palettes = neighbor.section.block_sections.read().map_err(|_| {
                WritingError::Message("neighbor block_sections read lock poisoned".into())
            })?;
            for (section, palette) in sections.iter_mut().zip(palettes.iter()) {
                let face = section.face_mut(direction);
                if let BlockPalette::Homogeneous(id) = palette {
                    if rules.is_solid(*id) {
                        face.fill(u16::MAX);
                    }
                    continue;
                }
                for (y, row) in face.iter_mut().enumerate() {
                    for i in 0..SIDE {
                        let (_, (x, z)) = direction.coordinates(i);
                        *row |= u16::from(rules.is_solid(palette.get(x, y, z))) << i;
                    }
                }
            }
        }
        Ok(Self {
            rules,
            origin: BlockPos::new(chunk.x * SIDE as i32, min_y, chunk.z * SIDE as i32),
            sections,
            missing,
            edges: Vec::new(),
        })
    }

    // Dense per-block decoys typically replace single-state sections with packed indices.
    pub(super) fn extra_capacity(&self) -> usize {
        match &self.rules.engine {
            Engine::Obfuscate(decoys) if decoys.indexed => {
                let bits = usize::from(encompassing_bits(decoys.choices.len()));
                self.sections.len() * (BlockPalette::VOLUME / u8::BITS as usize) * bits
            }
            _ => 0,
        }
    }

    pub(super) fn project(
        &mut self,
        palettes: &[BlockPalette],
        index: usize,
    ) -> Option<SectionBlocks> {
        let mask = self.sections.get_mut(index)?;
        let rules = self.rules;
        let palette = &palettes[index];
        let bottom = self.origin.0.y + (index * SIDE) as i32;
        let layer = |y: usize| BlockPos::new(self.origin.0.x, bottom + y as i32, self.origin.0.z);
        let fixed = match &rules.engine {
            Engine::Hide(_) => Some(rules.cover(layer(0))),
            Engine::Obfuscate(decoys) | Engine::ObfuscateLayer(decoys) => {
                (decoys.choices.len() == 1).then_some(decoys.choices[0])
            }
        };
        if !palette.contains_matching(|id| Some(id) != fixed && rules.is_target(id)) {
            return None;
        }

        if !mask.find_hidden(rules, palettes, index) {
            return None;
        }
        let missing = self.missing;
        if fixed.is_none()
            && let Engine::Obfuscate(decoys) = &rules.engine
        {
            let seeds = std::array::from_fn::<_, SIDE, _>(|y| decoys.layer_seed(layer(y)));
            let cover = |x, y, z| decoys.block(seeds[y], x, z);
            mask.record_edges(palette, cover, index, missing, &mut self.edges);
            if decoys.indexed
                && mask
                    .hidden
                    .iter()
                    .flatten()
                    .map(|row| row.count_ones())
                    .sum::<u32>()
                    >= (BlockPalette::VOLUME / 2) as u32
                && let Some(blocks) = mask.project_indexed(palette, decoys, &seeds)
            {
                return Some(blocks);
            }
            return Some(mask.project_blocks(palette, cover));
        }
        let layers = fixed.map_or_else(
            || std::array::from_fn(|y| rules.cover(layer(y))),
            |id| [id; SIDE],
        );
        let cover = |_, y, _| layers[y];
        mask.record_edges(palette, cover, index, missing, &mut self.edges);
        Some(mask.project_blocks(palette, cover))
    }

    pub(super) fn into_edges(self, chunk: &ChunkData, loaded: &LoadedChunks) -> ChunkEdges {
        if self.edges.is_empty() {
            return ChunkEdges::default();
        }
        let source = loaded
            .get(&Vector2::new(chunk.x, chunk.z))
            .filter(|entry| std::ptr::eq(entry.value().as_ref(), chunk))
            .map_or_else(Weak::new, |entry| Arc::downgrade(entry.value()));
        ChunkEdges {
            faces: self
                .edges
                .iter()
                .fold(MissingFaces::empty(), |faces, edge| faces | edge.face),
            source,
            sections: Some(self.edges.into()),
        }
    }

    pub(super) fn hides(&self, pos: &BlockPos) -> bool {
        let y = pos.0.y.wrapping_sub(self.origin.0.y) as usize;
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

    fn unpack(section: SectionBlocks) -> BlockPalette {
        let network = section.palette;
        let blocks = match network.palette {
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
        };
        assert_eq!(section.non_air, blocks.non_air_block_count());
        assert_eq!(section.liquid, blocks.liquid_block_count());
        blocks
    }

    fn obfuscation_rules(engine_mode: u8) -> AntiXray {
        AntiXray::new(
            &AntiXrayConfig {
                enabled: true,
                engine_mode,
                hidden_blocks: ["diamond_ore", "diamond_ore", "gold_ore", "chest", "air"]
                    .map(String::from)
                    .into(),
                replacement_blocks: ["stone", "ender_chest", "air"].map(String::from).into(),
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )
        .unwrap()
    }

    #[test]
    fn anti_xray_obfuscates_each_enclosed_target_with_weighted_non_entity_blocks() {
        let rules = obfuscation_rules(AntiXrayConfig::OBFUSCATE);
        let center = ChunkData::empty(0, 0);
        let mut mask = ChunkMask::new(&rules, &center, &LoadedChunks::default()).unwrap();
        let stone = Block::STONE.default_state.id;
        let diamond = Block::DIAMOND_ORE.default_state.id;
        let gold = Block::GOLD_ORE.default_state.id;
        let air = Block::AIR.default_state.id;
        let chest = Block::CHEST.default_state.id;
        let ender_chest = Block::ENDER_CHEST.default_state.id;
        let mut source = BlockPalette::Homogeneous(stone);
        source.set(0, 1, 0, diamond);
        source.set(1, 1, 0, diamond);
        source.set(8, 4, 5, chest);
        source.set(8, 8, 5, ender_chest);
        source.set(8, 12, 5, air);
        let projected = unpack(mask.project(std::slice::from_ref(&source), 0).unwrap());
        let Engine::Obfuscate(decoys) = &rules.engine else {
            panic!("expected per-block decoys");
        };
        // These four Stafford inputs select each weighted slot once, including both diamonds.
        assert_eq!(
            [(0, 0), (1, 0), (0, 4), (2, 0)].map(|(x, z)| decoys.block(0, x, z)),
            [diamond, diamond, gold, air],
        );
        assert_ne!(projected.get(8, 4, 5), chest);
        assert!(rules.protects(BlockPos::new(8, 4, 5), chest));
        assert!(!decoys.choices.contains(&chest));
        assert!(!decoys.choices.contains(&ender_chest));
        assert_ne!(projected.get(8, 8, 5), ender_chest);
        assert_eq!(projected.get(8, 12, 5), air);
        assert_eq!(projected.get(8, 12, 6), stone);
        assert!(!rules.is_target(air));

        // A decoy matching the real ore needs no boundary repair.
        let edges = mask.into_edges(&center, &LoadedChunks::default());
        let north = edges
            .sections
            .as_ref()
            .unwrap()
            .iter()
            .find(|edge| edge.face == MissingFaces::NORTH)
            .unwrap();
        for x in 0..SIDE {
            assert_eq!(
                north.rows[1] & (1 << x) != 0,
                projected.get(x, 1, 0) != source.get(x, 1, 0),
            );
        }
    }

    #[test]
    fn anti_xray_dense_indices_preserve_visible_states_and_counts() {
        let rules = AntiXray::new(
            &AntiXrayConfig {
                enabled: true,
                engine_mode: AntiXrayConfig::OBFUSCATE,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )
        .unwrap();
        let Engine::Obfuscate(decoys) = &rules.engine else {
            panic!("expected per-block decoys");
        };
        let mut source = BlockPalette::Homogeneous(Block::STONE.default_state.id);
        // Alternate two visible state IDs that collide in the low-byte lookup.
        let air = Block::AIR.default_state.id;
        let collision = (air.as_u16() + 256..=u16::MAX)
            .step_by(256)
            .filter_map(BlockStateId::new)
            .find(|&id| !rules.is_target(id) && !id.to_state().is_air())
            .expect("a visible state with the same low byte");
        for x in 0..SIDE {
            source.set(x, 5, 1, if x % 2 == 0 { air } else { collision });
        }
        source.set(3, 10, 7, Block::WATER.default_state.id);
        let chunk = ChunkData::empty(0, 0);
        for overflow in [false, true] {
            if overflow {
                // The top layer faces open sky. More than 64 visible states force a fallback.
                for i in 0..=u64::BITS as usize {
                    source.set(
                        i % SIDE,
                        LAST,
                        i / SIDE,
                        BlockStateId::new(i as u16).unwrap(),
                    );
                }
            }
            let mut mask = ChunkMask::new(&rules, &chunk, &LoadedChunks::default()).unwrap();
            let projected = mask.project(std::slice::from_ref(&source), 0).unwrap();
            if !overflow {
                let NetworkPalette::Indirect(ids) = &projected.palette.palette else {
                    panic!("dense section should fit a local palette");
                };
                assert!(ids.len() >= decoys.choices.len());
                assert!(
                    ids.iter()
                        .zip(&decoys.choices)
                        .all(|(&id, choice)| id == choice.as_u16())
                );
            }
            let actual = unpack(projected);
            for y in 0..SIDE {
                for z in 0..SIDE {
                    for x in 0..SIDE {
                        let pos = BlockPos::new(x as i32, chunk.section.min_y + y as i32, z as i32);
                        let expected = if mask.hides(&pos) {
                            rules.cover(pos)
                        } else {
                            source.get(x, y, z)
                        };
                        assert_eq!(actual.get(x, y, z), expected);
                    }
                }
            }
        }
    }

    #[test]
    fn anti_xray_per_block_covers_survive_reencoding_and_match_updates() {
        let rules = obfuscation_rules(AntiXrayConfig::OBFUSCATE);
        let center = ChunkData::empty(-3, -5);
        let loaded = LoadedChunks::default();
        let mut source = [
            BlockPalette::Homogeneous(Block::STONE.default_state.id),
            BlockPalette::Homogeneous(Block::STONE.default_state.id),
        ];
        let mut first = ChunkMask::new(&rules, &center, &loaded).unwrap();
        let _ = first.project(&source, 0);
        let before = unpack(first.project(&source, 1).unwrap());

        // Neither an earlier opening nor the identity of a buried target should change its cover.
        source[0].set(1, 3, 5, Block::AIR.default_state.id);
        source[1].set(8, 7, 3, Block::DIAMOND_ORE.default_state.id);
        let mut next = ChunkMask::new(&rules, &center, &loaded).unwrap();
        let _ = next.project(&source, 0);
        let after = unpack(next.project(&source, 1).unwrap());
        for y in [0, 7, LAST - 1] {
            for z in 0..SIDE {
                for x in 0..SIDE {
                    let pos = BlockPos::new(
                        center.x * SIDE as i32 + x as i32,
                        center.section.min_y + (SIDE + y) as i32,
                        center.z * SIDE as i32 + z as i32,
                    );
                    assert_eq!(before.get(x, y, z), after.get(x, y, z));
                    assert_eq!(before.get(x, y, z), rules.cover(pos));
                }
            }
        }
    }

    #[test]
    fn anti_xray_picks_one_decoy_per_layer_across_section_boundaries() {
        let rules = obfuscation_rules(AntiXrayConfig::OBFUSCATE_LAYER);
        let center = ChunkData::empty(0, 0);
        let mut mask = ChunkMask::new(&rules, &center, &LoadedChunks::default()).unwrap();
        let stone = Block::STONE.default_state.id;
        let diamond = Block::DIAMOND_ORE.default_state.id;
        let gold = Block::GOLD_ORE.default_state.id;
        let air = Block::AIR.default_state.id;
        let mut source = [
            BlockPalette::Homogeneous(stone),
            BlockPalette::Homogeneous(stone),
        ];
        source[0].set(2, 1, 4, gold);
        source[0].set(4, 2, 4, air);
        source[0].set(8, 2, 8, diamond);
        let lower = unpack(mask.project(&source, 0).unwrap());
        let upper = unpack(mask.project(&source, 1).unwrap());

        assert_eq!(lower.get(2, 0, 4), stone);
        assert_eq!(lower.get(5, 2, 4), stone);
        assert_eq!(upper.get(1, LAST, 1), stone);
        for y in 1..2 * SIDE - 1 {
            let section = if y < SIDE { &lower } else { &upper };
            let decoy = section.get(1, y % SIDE, 1);
            assert!([diamond, gold, air].contains(&decoy));
            assert_eq!(section.get(LAST, y % SIDE, LAST), decoy);
            let pos = BlockPos::new(8, center.section.min_y + y as i32, 8);
            assert_eq!(rules.cover(pos), decoy);
        }
        assert_eq!(source[0].get(8, 2, 8), diamond);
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
        // A newly generated chunk can be sent before the adjacent chunk is published.
        assert_eq!(projected(), Block::DEEPSLATE.default_state.id);
        let east = ChunkData::empty_sync(1, 0);
        loaded.insert(Vector2::new(1, 0), east.clone());
        assert_eq!(projected(), ore);
        east.section.set_block_absolute_y(0, -1, 3, stone);
        assert_eq!(projected(), Block::DEEPSLATE.default_state.id);
        center
            .section
            .set_block_absolute_y(LAST, 0, 3, Block::AIR.default_state.id);
        assert_eq!(projected(), ore);
    }
}
