use crate::net::chunk_sender::ChunkPacketCache;
use crate::net::java::JavaClient;
use crate::server::Server;
use arc_swap::ArcSwap;
use bitflags::bitflags;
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

/// Modes 2 and 3 share the changed edge cells with the cached packet until delivery.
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
    pub(crate) const fn has_masks(&self) -> bool {
        self.sections.is_some()
    }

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
                    // A custom replacement list can require a full client block entity snapshot.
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
    Obfuscate(Box<[BlockStateId]>),
    ObfuscateLayer(Box<[BlockStateId]>),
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

pub struct AntiXray {
    // Only protected payloads. Bypass recipients use the world's original cache.
    pub(crate) encoded_chunks: ChunkPacketCache,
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
        let engine = if matches!(
            config.engine_mode,
            AntiXrayConfig::OBFUSCATE | AntiXrayConfig::OBFUSCATE_LAYER
        ) {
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
            let choices = choices.into_boxed_slice();
            if config.engine_mode == AntiXrayConfig::OBFUSCATE_LAYER {
                Engine::ObfuscateLayer(choices)
            } else {
                Engine::Obfuscate(choices)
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

    const fn uses_edge_updates(&self) -> bool {
        matches!(
            self.engine,
            Engine::Obfuscate(_) | Engine::ObfuscateLayer(_)
        )
    }

    fn section_count(&self, chunk: &ChunkData) -> usize {
        let height = self
            .max_block_height
            .saturating_sub(chunk.section.min_y)
            .max(0);
        (height as usize / SIDE).min(chunk.section.count)
    }

    pub(crate) fn may_expose(
        &self,
        chunk: &ChunkData,
        neighbor: &ChunkData,
        face: MissingFaces,
    ) -> bool {
        // Called under the sender lock. Never wait for either palette lock.
        // On contention let the ordinary Rayon encoder do the full check.
        let Ok(inside) = chunk.section.block_sections.try_read() else {
            return true;
        };
        let Ok(outside) = neighbor.section.block_sections.try_read() else {
            return true;
        };
        for (source, adjacent) in inside
            .iter()
            .zip(outside.iter())
            .take(self.section_count(chunk))
        {
            if matches!(adjacent, BlockPalette::Homogeneous(id) if self.is_solid(*id))
                || !source.contains_matching(|id| self.is_target(id))
            {
                continue;
            }
            for y in 0..SIDE {
                for i in 0..SIDE {
                    let ((x, z), (nx, nz)) = face.coordinates(i);
                    if self.is_target(source.get(x, y, z))
                        && !self.is_solid(adjacent.get(nx, y, nz))
                    {
                        return true;
                    }
                }
            }
        }
        false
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

    fn project(
        &self,
        palette: &BlockPalette,
        mut cover: impl FnMut(usize) -> BlockStateId,
        index: usize,
        missing: MissingFaces,
        edges: &mut Vec<EdgeSection>,
    ) -> SectionBlocks {
        if missing.is_empty() {
            return self.project_blocks(palette, |_, y, _| cover(y));
        }

        let mut columns = [MissingFaces::empty(); SIDE];
        let mut rows = [MissingFaces::empty(); SIDE];
        columns[0] = missing & MissingFaces::WEST;
        columns[LAST] = missing & MissingFaces::EAST;
        rows[0] = missing & MissingFaces::NORTH;
        rows[LAST] = missing & MissingFaces::SOUTH;

        // Compare the actual draw while writing. A matching decoy needs no
        // correction, and drawing again would change mode 2's random sequence.
        let [mut west, mut east, mut north, mut south] = [[0u16; SIDE]; 4];
        let projected = self.project_blocks(palette, |x, y, z| {
            let decoy = cover(y);
            let faces = columns[x] | rows[z];
            if !faces.is_empty() && palette.get(x, y, z) != decoy {
                if faces.contains(MissingFaces::WEST) {
                    west[y] |= 1 << z;
                }
                if faces.contains(MissingFaces::EAST) {
                    east[y] |= 1 << z;
                }
                if faces.contains(MissingFaces::NORTH) {
                    north[y] |= 1 << x;
                }
                if faces.contains(MissingFaces::SOUTH) {
                    south[y] |= 1 << x;
                }
            }
            decoy
        });
        for (face, rows) in [
            (MissingFaces::WEST, west),
            (MissingFaces::EAST, east),
            (MissingFaces::NORTH, north),
            (MissingFaces::SOUTH, south),
        ] {
            if rows.iter().any(|&row| row != 0) {
                edges.push(EdgeSection { index, face, rows });
            }
        }
        projected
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
    min_y: i32,
    sections: Vec<SectionMask>,
    missing: MissingFaces,
    edges: Vec<EdgeSection>,
    random_state: u32,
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
        let random_state = match &rules.engine {
            Engine::Obfuscate(choices) | Engine::ObfuscateLayer(choices) if choices.len() > 1 => {
                rand::random::<NonZeroU32>().get()
            }
            _ => 0,
        };
        Ok(Self {
            rules,
            min_y,
            sections,
            missing,
            edges: Vec::new(),
            random_state,
        })
    }

    pub(super) fn project(
        &mut self,
        palettes: &[BlockPalette],
        index: usize,
    ) -> Option<SectionBlocks> {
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
            Engine::Obfuscate(choices) | Engine::ObfuscateLayer(choices) => choices,
        };
        let fixed = (choices.len() == 1).then_some(choices[0]);
        // Paper advances once per horizontal layer, including layers without
        // targets. An all-air section has no palette data to obfuscate.
        let layers = if fixed.is_none() && matches!(rules.engine, Engine::ObfuscateLayer(_)) {
            if matches!(palette, BlockPalette::Homogeneous(id) if *id == Block::AIR.default_state.id)
            {
                return None;
            }
            Some(std::array::from_fn::<_, SIDE, _>(|_| {
                random_cover(&mut self.random_state, choices)
            }))
        } else {
            None
        };
        if !palette.contains_matching(|id| Some(id) != fixed && rules.is_target(id)) {
            return None;
        }

        if !mask.find_hidden(rules, palettes, index) {
            return None;
        }
        let missing = if rules.uses_edge_updates() {
            self.missing
        } else {
            MissingFaces::empty()
        };
        if let Some(layers) = layers {
            return Some(mask.project(palette, |y| layers[y], index, missing, &mut self.edges));
        }
        Some(mask.project(
            palette,
            |_| fixed.unwrap_or_else(|| random_cover(&mut self.random_state, choices)),
            index,
            missing,
            &mut self.edges,
        ))
    }

    pub(super) fn into_edges(self, chunk: &ChunkData, loaded: &LoadedChunks) -> ChunkEdges {
        if self.missing.is_empty() {
            return ChunkEdges::default();
        }
        if self.rules.uses_edge_updates() {
            if self.edges.is_empty() {
                return ChunkEdges::default();
            }
            let source = loaded
                .get(&Vector2::new(chunk.x, chunk.z))
                .filter(|entry| std::ptr::eq(entry.value().as_ref(), chunk))
                .map_or_else(Weak::new, |entry| Arc::downgrade(entry.value()));
            return ChunkEdges {
                faces: self
                    .edges
                    .iter()
                    .fold(MissingFaces::empty(), |faces, edge| faces | edge.face),
                source,
                sections: Some(self.edges.into()),
            };
        }
        let mut affected = MissingFaces::empty();
        // Only a replacement on the missing face can need a later correction.
        for section in &self.sections {
            if affected == self.missing {
                break;
            }
            for layer in &section.hidden {
                if layer[0] != 0 {
                    affected.insert(MissingFaces::NORTH);
                }
                if layer[LAST] != 0 {
                    affected.insert(MissingFaces::SOUTH);
                }
                let columns = layer.iter().fold(0, |columns, row| columns | row);
                if columns & 1 != 0 {
                    affected.insert(MissingFaces::WEST);
                }
                if columns & (1 << LAST) != 0 {
                    affected.insert(MissingFaces::EAST);
                }
            }
            affected &= self.missing;
        }
        ChunkEdges {
            faces: affected,
            ..Default::default()
        }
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
        mask.random_state = 0x1234_5678;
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
        let projected = unpack(mask.project(&[source], 0).unwrap());
        // First eight replacements in Paper's xorshift32 sequence for this seed.
        assert_eq!(
            std::array::from_fn(|i| projected.get(i, 1, 0)),
            [gold, diamond, diamond, gold, diamond, diamond, gold, air],
        );
        assert_eq!(projected.get(8, 4, 5), chest);
        assert_ne!(projected.get(8, 8, 5), ender_chest);
        assert_eq!(projected.get(8, 12, 5), air);
        assert_eq!(projected.get(8, 12, 6), stone);
        assert!(!rules.is_target(air));

        // Both ores touch the missing north face. Only the second drew its real state.
        let edges = mask.into_edges(&center, &LoadedChunks::default());
        let north = edges
            .sections
            .as_ref()
            .unwrap()
            .iter()
            .find(|edge| edge.face == MissingFaces::NORTH)
            .unwrap();
        assert_eq!(north.rows[1], u16::MAX ^ 0b10);
    }

    #[test]
    fn anti_xray_picks_one_decoy_per_layer_across_section_boundaries() {
        let rules = obfuscation_rules(AntiXrayConfig::OBFUSCATE_LAYER);
        let center = ChunkData::empty(0, 0);
        let mut mask = ChunkMask::new(&rules, &center, &LoadedChunks::default()).unwrap();
        mask.random_state = 0x1234_5679;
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

        // Paper consumes the first draw even though the bottom layer is exposed.
        assert_eq!(lower.get(2, 0, 4), stone);
        assert_eq!(lower.get(2, 1, 4), diamond);
        assert_eq!(lower.get(LAST, 1, LAST), diamond);
        assert_eq!(lower.get(5, 2, 4), stone);
        assert_eq!(lower.get(8, 2, 8), air);
        assert_eq!(lower.get(1, 2, 1), air);
        assert_eq!(lower.get(1, 3, 1), gold);
        assert_eq!(lower.get(1, LAST, 1), diamond);
        assert_eq!(upper.get(1, 0, 1), air);
        assert_eq!(upper.get(1, 1, 1), diamond);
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
