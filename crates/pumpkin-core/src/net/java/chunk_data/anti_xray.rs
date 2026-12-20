use crate::net::chunk_sender::EncodedChunk;
use crate::net::java::JavaClient;
use crate::server::Server;
use dashmap::DashMap;
use pumpkin_config::world::AntiXrayConfig;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::{Block, BlockId, BlockStateId};
use pumpkin_protocol::ser::WritingError;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_world::chunk::{ChunkData, palette::BlockPalette};
use pumpkin_world::level::SyncChunk;
use rustc_hash::FxBuildHasher;
use std::sync::{Arc, Weak};
use tracing::warn;

pub const BYPASS_PERMISSION: &str = "paper.antixray.bypass";
const SIDE: usize = BlockPalette::SIZE;
const LAST: usize = SIDE - 1;

pub(super) type LoadedChunks = DashMap<Vector2<i32>, SyncChunk, FxBuildHasher>;

#[derive(Clone, Copy, Default)]
struct State {
    solid: bool,
    target: bool,
}

pub struct AntiXray {
    // Only protected payloads. Bypass recipients use the world's original cache.
    pub(crate) encoded_chunks: DashMap<Vector2<i32>, EncodedChunk>,
    pub(crate) max_block_height: i32,
    pub(crate) update_radius: i32,
    use_permission: bool,
    states: Box<[State]>,
    cover: Option<BlockStateId>,
}

impl AntiXray {
    pub(crate) fn for_world(server: &Weak<Server>, dimension: &Dimension) -> Option<Arc<Self>> {
        let server = server.upgrade()?;
        Self::new(&server.advanced_config.world.anti_xray, dimension).map(Arc::new)
    }

    pub(crate) fn new(config: &AntiXrayConfig, dimension: &Dimension) -> Option<Self> {
        let config = config.for_dimension(dimension.minecraft_name);
        if !config.enabled {
            return None;
        }

        let mut states = vec![State::default(); usize::from(BlockStateId::COUNT)];
        for name in &config.hidden_blocks {
            let Some(block) = Block::from_name(name) else {
                warn!("Unknown Anti-Xray block {name}");
                continue;
            };
            if !block.default_state.is_air() {
                for state in block.states {
                    states[usize::from(state.id.as_u16())].target = true;
                }
            }
        }
        if !states.iter().any(|state| state.target) {
            return None;
        }

        for id in (0..BlockStateId::COUNT).filter_map(BlockStateId::new) {
            let solid = id.to_state().is_solid_block()
                && !matches!(
                    id.to_block_id(),
                    BlockId::SPAWNER
                        | BlockId::BARRIER
                        | BlockId::SHULKER_BOX
                        | BlockId::SLIME_BLOCK
                        | BlockId::MANGROVE_ROOTS
                );
            states[usize::from(id.as_u16())].solid =
                solid || (config.lava_obscures && id == Block::LAVA.default_state.id);
        }

        let cover = if dimension.id == Dimension::THE_NETHER.id {
            Some(Block::NETHERRACK.default_state.id)
        } else if dimension.id == Dimension::THE_END.id {
            Some(Block::END_STONE.default_state.id)
        } else {
            None
        };
        Some(Self {
            encoded_chunks: DashMap::new(),
            max_block_height: config.max_block_height & !(LAST as i32),
            update_radius: config.update_radius.clamp(0, 2),
            use_permission: config.use_permission,
            states: states.into_boxed_slice(),
            cover,
        })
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
        self.states[usize::from(id.as_u16())].solid
    }

    pub(crate) fn is_target(&self, id: BlockStateId) -> bool {
        self.states[usize::from(id.as_u16())].target
    }
}

#[derive(Clone, Default)]
struct SectionMask {
    west: [u16; SIDE],
    east: [u16; SIDE],
    north: [u16; SIDE],
    south: [u16; SIDE],
    hidden: [[u16; SIDE]; SIDE],
}

pub(super) struct ChunkMask<'a> {
    rules: &'a AntiXray,
    min_y: i32,
    sections: Vec<SectionMask>,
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
        Ok(Self {
            rules,
            min_y,
            sections,
        })
    }

    pub(super) fn project(
        &mut self,
        palettes: &[BlockPalette],
        index: usize,
    ) -> Option<BlockPalette> {
        let mask = self.sections.get_mut(index)?;
        let rules = self.rules;
        let palette = &palettes[index];
        let bottom = self.min_y + (index * SIDE) as i32;
        let cover = rules.cover.unwrap_or(if bottom < 0 {
            Block::DEEPSLATE.default_state.id
        } else {
            Block::STONE.default_state.id
        });
        if !palette.contains_matching(|id| id != cover && rules.is_target(id)) {
            return None;
        }

        let below = index.checked_sub(1).map(|i| &palettes[i]);
        let above = palettes.get(index + 1);
        let solid = |x, y, z| rules.is_solid(palette.get(x, y, z));
        Some(BlockPalette::from_fn(|x, y, z| {
            let id = palette.get(x, y, z);
            if id == cover || !rules.is_target(id) {
                return id;
            }

            let enclosed = (if x == 0 {
                mask.west[y] & (1 << z) != 0
            } else {
                solid(x - 1, y, z)
            }) && (if x == LAST {
                mask.east[y] & (1 << z) != 0
            } else {
                solid(x + 1, y, z)
            }) && (if z == 0 {
                mask.north[y] & (1 << x) != 0
            } else {
                solid(x, y, z - 1)
            }) && (if z == LAST {
                mask.south[y] & (1 << x) != 0
            } else {
                solid(x, y, z + 1)
            }) && (if y == 0 {
                below.is_some_and(|p| rules.is_solid(p.get(x, LAST, z)))
            } else {
                solid(x, y - 1, z)
            }) && (if y == LAST {
                above.is_some_and(|p| rules.is_solid(p.get(x, 0, z)))
            } else {
                solid(x, y + 1, z)
            });
            if enclosed {
                mask.hidden[y][z] |= 1 << x;
                cover
            } else {
                id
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
            mask.project(&sections, below).unwrap().get(LAST, LAST, 3)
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
