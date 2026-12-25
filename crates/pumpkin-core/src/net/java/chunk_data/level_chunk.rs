//! `LEVEL_CHUNK_WITH_LIGHT`: heightmaps, block and biome sections, block entities, light.

use super::anti_xray::{AntiXray, ChunkEdges, ChunkMask, LoadedChunks, SectionBlocks};
use super::light;
use super::util::write_compound_nbt;
use bytes::{Buf, Bytes};
use pumpkin_data::block_properties::{
    BLOCK_ENTITY_TYPES, TrialSpawnerLikeProperties, TrialSpawnerState,
};
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_data::packet::clientbound::play::LEVEL_CHUNK_WITH_LIGHT;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::ClientPacket;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::packet::MultiVersionJavaPacket;
use pumpkin_protocol::ser::{NetworkWriteExt, WritingError};
use pumpkin_util::math::position::{BlockPos, get_local_cord};
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_world::chunk::ChunkData;
use pumpkin_world::chunk::palette::{
    BlockPalette, NetworkPalette, NetworkSerialization, SectionBiomePalette,
};
use rustc_hash::FxHashMap;
use std::io::Write;

struct ProtectedChunk<'a> {
    blocks: ChunkMask<'a>,
    max_block_height: i32,
    entity_types: FxHashMap<BlockPos, u16>,
}

impl<'a> ProtectedChunk<'a> {
    fn new(
        rules: &'a AntiXray,
        chunk: &ChunkData,
        loaded: &LoadedChunks,
    ) -> Result<Self, WritingError> {
        let blocks = ChunkMask::new(rules, chunk, loaded)?;
        // Snapshot keys only. The section lock must never nest with the entity lock.
        let entity_types = chunk
            .pending_block_entities
            .lock()
            .map_err(|_| WritingError::Message("block_entities lock poisoned".into()))?
            .keys()
            .filter(|pos| pos.0.y < rules.max_block_height)
            .map(|&pos| (pos, u16::MAX))
            .collect();
        Ok(Self {
            blocks,
            max_block_height: rules.max_block_height,
            entity_types,
        })
    }
}

/// Sent by the server to provide the client with the full data for a chunk.
///
/// This includes heightmaps, the actual block and biome data (organized into sections),
/// block entities (like signs or chests), and the light level information for both
/// sky and block light.
pub struct CChunkData<'a> {
    pub chunk: &'a ChunkData,
    pub biomes: &'a [SectionBiomePalette],
    pub has_skylight: bool,
}

impl MultiVersionJavaPacket for CChunkData<'_> {
    fn to_id(version: JavaMinecraftVersion) -> i32 {
        LEVEL_CHUNK_WITH_LIGHT.to_id(version)
    }
}

impl<'a> CChunkData<'a> {
    #[must_use]
    pub const fn new(
        chunk: &'a ChunkData,
        biomes: &'a [SectionBiomePalette],
        has_skylight: bool,
    ) -> Self {
        Self {
            chunk,
            biomes,
            has_skylight,
        }
    }
}

impl ClientPacket for CChunkData<'_> {
    fn write_packet_data(
        &self,
        mut write: impl Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        self.write_header(&mut write)?;
        let mut sections = Vec::new();
        self.write_sections(&mut sections, None)?;
        write.write_var_int(&Self::section_length(sections.len())?)?;
        write.write_slice(&sections)?;
        self.write_tail(write, *version, None)
    }
}

impl CChunkData<'_> {
    pub(crate) fn encode(
        &self,
        loaded: &LoadedChunks,
        anti_xray: Option<&AntiXray>,
    ) -> Result<(Bytes, ChunkEdges), WritingError> {
        const INITIAL_CAPACITY: usize = 32 * 1024;
        let mut mask = anti_xray
            .filter(|rules| rules.max_block_height > self.chunk.section.min_y)
            .map(|rules| ProtectedChunk::new(rules, self.chunk, loaded))
            .transpose()?;
        let extra = mask.as_ref().map_or(0, |mask| mask.blocks.extra_capacity());
        let mut buf = Vec::with_capacity(INITIAL_CAPACITY + extra.min(INITIAL_CAPACITY));
        buf.write_var_int(&VarInt(Self::to_id(CURRENT_MC_VERSION)))?;
        self.write_header(&mut buf)?;

        // The section length is only known after masking. Move the short header
        // into the unused prefix so the section bytes never need a second buffer.
        let header_len = buf.len();
        let sections_start = header_len + VarInt::MAX_SIZE.get();
        buf.resize(sections_start, 0);
        self.write_sections(&mut buf, mask.as_mut())?;
        let length = Self::section_length(buf.len() - sections_start)?;
        let skip = VarInt::MAX_SIZE.get() - length.written_size();
        buf.copy_within(..header_len, skip);
        let mut prefix = &mut buf[header_len + skip..sections_start];
        length.encode(&mut prefix)?;
        self.write_tail(&mut buf, CURRENT_MC_VERSION, mask.as_ref())?;
        // Sparse terrain may not use the extra room. Bytes retains the allocation.
        if extra != 0 && buf.capacity() - buf.len() >= extra {
            buf.shrink_to_fit();
        }
        let mut packet = Bytes::from(buf);
        packet.advance(skip);
        Ok((
            packet,
            mask.map_or_else(ChunkEdges::default, |mask| {
                mask.blocks.into_edges(self.chunk, loaded)
            }),
        ))
    }

    fn section_length(len: usize) -> Result<VarInt, WritingError> {
        len.try_into()
            .map_err(|_| WritingError::Message(format!("{len} is not representable as a VarInt!")))
    }

    fn write_header(&self, write: &mut impl Write) -> Result<(), WritingError> {
        let chunk = self.chunk;
        write.write_i32_be(chunk.x)?;
        write.write_i32_be(chunk.z)?;

        {
            let heightmaps = chunk
                .heightmap
                .lock()
                .map_err(|_| WritingError::Message("heightmap lock poisoned".into()))?;
            write.write_var_int(&VarInt(3))?; // Map size
            for (index, data) in [
                (1, heightmaps.world_surface.as_deref()),
                (4, heightmaps.motion_blocking.as_deref()),
                (5, heightmaps.motion_blocking_no_leaves.as_deref()),
            ] {
                let data = data.unwrap_or(&[0; 37]);
                write.write_var_int(&VarInt(index))?;
                write.write_var_int(&VarInt(data.len() as i32))?;
                for val in data {
                    write.write_i64_be(*val)?;
                }
            }
        }

        Ok(())
    }

    fn write_sections(
        &self,
        sections_buf: &mut Vec<u8>,
        mut mask: Option<&mut ProtectedChunk<'_>>,
    ) -> Result<(), WritingError> {
        let chunk = self.chunk;
        let block_sections = chunk
            .section
            .block_sections
            .read()
            .map_err(|_| WritingError::Message("block_sections read lock poisoned".into()))?;
        for (section_index, block_palette) in block_sections.iter().enumerate() {
            let blocks = mask
                .as_mut()
                .and_then(|mask| mask.blocks.project(&block_sections, section_index))
                .unwrap_or_else(|| SectionBlocks {
                    non_air: block_palette.non_air_block_count(),
                    liquid: block_palette.liquid_block_count(),
                    palette: block_palette.convert_network(),
                });
            sections_buf.write_i16_be(blocks.non_air as i16)?;
            sections_buf.write_i16_be(blocks.liquid as i16)?;
            write_palette(sections_buf, blocks.palette)?;

            let biomes = self.biomes.get(section_index).ok_or_else(|| {
                WritingError::Message(format!("no upscaled biomes for section {section_index}"))
            })?;
            write_palette(sections_buf, biomes.convert_network())?;
        }
        if let Some(mask) = mask {
            mask.entity_types.retain(|pos, kind| {
                if mask.blocks.hides(pos) {
                    return false;
                }
                let Some(id) = AntiXray::palette_state(&block_sections, chunk.section.min_y, *pos)
                else {
                    return false;
                };
                let block = id.to_block();
                *kind = block.block_entity_type;
                block.has_block_entity()
            });
        }

        Ok(())
    }

    fn write_tail(
        &self,
        mut write: impl Write,
        version: JavaMinecraftVersion,
        mask: Option<&ProtectedChunk<'_>>,
    ) -> Result<(), WritingError> {
        let chunk = self.chunk;
        let mut trials = Vec::new();
        {
            let block_entities = chunk
                .pending_block_entities
                .lock()
                .map_err(|_| WritingError::Message("block_entities lock poisoned".into()))?;
            let visible = block_entities.iter().filter_map(|(pos, nbt)| {
                let id = if let Some(mask) = mask.filter(|mask| pos.0.y < mask.max_block_height) {
                    let kind = usize::from(*mask.entity_types.get(pos)?);
                    let name = nbt.get_string("id")?;
                    if name.strip_prefix("minecraft:").unwrap_or(name)
                        != *BLOCK_ENTITY_TYPES.get(kind)?
                    {
                        return None;
                    }
                    kind
                } else {
                    nbt.get_string("id").map_or(0, |id_str| {
                        let name = id_str.split(':').next_back().unwrap_or(id_str);
                        BLOCK_ENTITY_TYPES
                            .iter()
                            .position(|&n| n == name)
                            .unwrap_or(0)
                    })
                };
                Some((pos, nbt, id))
            });
            let count = if mask.is_some() {
                visible.clone().count()
            } else {
                block_entities.len()
            };
            write.write_var_int(&VarInt(count as i32))?;
            for (pos, nbt, id) in visible {
                if matches!(
                    nbt.get_string("id"),
                    Some(
                        "trial_spawner"
                            | crate::block::entities::trial_spawner::TrialSpawnerBlockEntity::ID
                    )
                ) {
                    let data = nbt.get_compound("spawner_data").unwrap_or(nbt);
                    let mut tag = NbtCompound::new();
                    if let Some(spawn) = data.get_compound("spawn_data") {
                        tag.put_compound("spawn_data", spawn.clone());
                    }
                    trials.push(TrialSpawnerUpdate {
                        pos: *pos,
                        id,
                        tag,
                        next: data.get_long("next_mob_spawns_at").unwrap_or_default(),
                    });
                    continue;
                }
                // Command text and output are sent only when a game master opens the editor.
                if matches!(
                    nbt.get_string("id"),
                    Some(
                        "command_block"
                            | crate::block::entities::command_block::CommandBlockEntity::ID
                    )
                ) {
                    write_entry(&mut write, version, pos, id, &NbtCompound::new())?;
                    continue;
                }
                let mut client_nbt = nbt.clone();
                for key in [
                    "id",
                    "x",
                    "y",
                    "z",
                    "LootTable",
                    "LootTableSeed",
                    "SpawnPotentials",
                    "PumpkinCustomData",
                    "BukkitValues",
                ] {
                    client_nbt.child_tags.remove(key);
                }
                write_entry(&mut write, version, pos, id, &client_nbt)?;
            }
        }
        if !trials.is_empty() {
            let block_sections =
                chunk.section.block_sections.read().map_err(|_| {
                    WritingError::Message("block_sections read lock poisoned".into())
                })?;
            for mut trial in trials {
                if trial.is_active(&block_sections, chunk.section.min_y) {
                    trial.tag.put_long("next_mob_spawns_at", trial.next);
                }
                write_entry(&mut write, version, &trial.pos, trial.id, &trial.tag)?;
            }
        }

        // Same masks as LIGHT_UPDATE, see `light::sky_light_masks`.
        light::write_chunk_light(chunk, self.has_skylight, &mut write, version)
    }
}

struct TrialSpawnerUpdate {
    pos: BlockPos,
    id: usize,
    tag: NbtCompound,
    next: i64,
}

impl TrialSpawnerUpdate {
    fn is_active(&self, sections: &[BlockPalette], min_y: i32) -> bool {
        let rel = self.pos.chunk_relative_position();
        let Some(y) = rel
            .y
            .checked_sub(min_y)
            .and_then(|y| usize::try_from(y).ok())
        else {
            return false;
        };
        let Some(section) = sections.get(y / BlockPalette::SIZE) else {
            return false;
        };
        let state = section.get(rel.x as usize, y % BlockPalette::SIZE, rel.z as usize);
        state.to_block().id == pumpkin_data::BlockId::TRIAL_SPAWNER
            && TrialSpawnerLikeProperties::from_state_id(state).trial_spawner_state
                == TrialSpawnerState::Active
    }
}

fn write_entry(
    mut write: impl Write,
    version: JavaMinecraftVersion,
    pos: &BlockPos,
    id: usize,
    tag: &NbtCompound,
) -> Result<(), WritingError> {
    let local_xz = ((get_local_cord(pos.0.x) & 0xF) << 4) | (get_local_cord(pos.0.z) & 0xF);
    write.write_u8(local_xz as u8)?;
    write.write_i16_be(pos.0.y as i16)?;
    write.write_var_int(&VarInt(id as i32))?;
    write_compound_nbt(&mut write, tag, version)
}

/// One paletted container: bits per entry, palette, then the packed longs without a length.
fn write_palette<V: Copy + Into<VarInt>>(
    buf: &mut Vec<u8>,
    network: NetworkSerialization<V>,
) -> Result<(), WritingError> {
    buf.write_u8(network.bits_per_entry)?;
    match network.palette {
        NetworkPalette::Single(registry_id) => buf.write_var_int(&registry_id.into())?,
        NetworkPalette::Indirect(palette) => {
            buf.write_var_int(&palette.len().try_into().map_err(|_| {
                WritingError::Message(format!(
                    "{} is not representable as a VarInt!",
                    palette.len()
                ))
            })?)?;
            for registry_id in &palette {
                buf.write_var_int(&(*registry_id).into())?;
            }
        }
        NetworkPalette::Direct => {}
    }
    for packed in &network.packed_data {
        buf.write_i64_be(*packed)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_world::biome::cached_chunk_resolver::CachedChunkBiomeResolver;

    fn test_biomes(chunk: &ChunkData) -> Box<[SectionBiomePalette]> {
        CachedChunkBiomeResolver::new(chunk, &dashmap::DashMap::default(), 0).fill_sections()
    }

    #[test]
    fn trial_spawner_chunk_only_exposes_display_data_and_active_timer()
    -> Result<(), Box<dyn std::error::Error>> {
        let chunk = ChunkData::empty(0, 0);
        let pos = BlockPos::new(1, 64, 1);
        let block = &pumpkin_data::Block::TRIAL_SPAWNER;
        let mut props = TrialSpawnerLikeProperties::from_state_id(block.default_state.id);
        let mut saved = NbtCompound::new();
        saved.put_string("id", "minecraft:trial_spawner".to_owned());
        saved.put_string("normal_config", "test:private".to_owned());
        saved.put_compound("spawn_data", NbtCompound::new());
        saved.put_long("next_mob_spawns_at", 42);
        chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(pos, saved);
        let biomes = test_biomes(&chunk);
        let packet = CChunkData::new(&chunk, &biomes, true);
        for state in [
            TrialSpawnerState::WaitingForPlayers,
            TrialSpawnerState::Active,
        ] {
            props.trial_spawner_state = state;
            chunk
                .section
                .set_block_absolute_y(1, 64, 1, props.to_state_id(block));
            let mut buf = Vec::new();
            packet.write_packet_data(&mut buf, &JavaMinecraftVersion::V_26_4_1)?;
            let contains = |key: &[u8]| buf.windows(key.len()).any(|bytes| bytes == key);
            assert!(contains(b"spawn_data"));
            assert!(!contains(b"normal_config"));
            assert_eq!(
                contains(b"next_mob_spawns_at"),
                state == TrialSpawnerState::Active
            );
        }
        Ok(())
    }

    #[test]
    fn anti_xray_only_sends_nbt_matching_the_visible_section_snapshot() {
        use pumpkin_config::world::AntiXrayConfig;
        use pumpkin_data::{Block, dimension::Dimension};
        use pumpkin_nbt::compound::NbtCompound;
        use pumpkin_world::chunk::palette::BlockPalette;

        let chunk = ChunkData::empty(0, 0);
        let section = (-chunk.section.min_y) as usize / BlockPalette::SIZE;
        chunk.section.block_sections.write().unwrap()[section] =
            BlockPalette::Homogeneous(Block::STONE.default_state.id);
        let cases = [
            (2, 4, &Block::CAMPFIRE, "buried_campfire", false),
            (5, 4, &Block::CAMPFIRE, "exposed_campfire", true),
            (8, 4, &Block::CHEST, "changed_entity_type", false),
            (11, 4, &Block::STONE, "removed_entity", false),
            (11, 16, &Block::STONE, "above_limit", true),
        ];
        for &(x, y, block, marker, _) in &cases {
            let pos = BlockPos::new(x, y, 5);
            chunk
                .section
                .set_block_absolute_y(x as usize, y, 5, block.default_state.id);
            let mut nbt = NbtCompound::new();
            nbt.put_string("id", "minecraft:campfire".into());
            nbt.put_string("CustomName", marker.into());
            chunk
                .pending_block_entities
                .lock()
                .unwrap()
                .insert(pos, nbt);
        }
        chunk
            .section
            .set_block_absolute_y(5, 5, 5, Block::AIR.default_state.id);
        let config = AntiXrayConfig {
            enabled: true,
            max_block_height: 16,
            hidden_blocks: vec!["campfire".into()],
            ..Default::default()
        };
        let rules = AntiXray::new(&config, &Dimension::OVERWORLD).unwrap();
        let loaded = LoadedChunks::default();
        let biomes = test_biomes(&chunk);
        let packet = CChunkData::new(&chunk, &biomes, true);
        let protected = packet.encode(&loaded, Some(&rules)).unwrap().0;
        let raw = packet.encode(&loaded, None).unwrap().0;
        for (_, _, _, marker, visible) in cases {
            let contains =
                |data: &Bytes| data.windows(marker.len()).any(|s| s == marker.as_bytes());
            assert!(contains(&raw), "{marker}");
            assert_eq!(contains(&protected), visible, "{marker}");
        }
    }

    #[test]
    fn anti_xray_section_counts_match_air_and_water_decoys() {
        use pumpkin_config::world::AntiXrayConfig;
        use pumpkin_data::{Block, dimension::Dimension};
        use pumpkin_world::chunk::{ChunkSections, palette::BlockPalette};

        let mut chunk = ChunkData::empty(0, 0);
        chunk.section = ChunkSections::new(1, 0);
        chunk.section.block_sections.write().unwrap()[0] =
            BlockPalette::Homogeneous(Block::STONE.default_state.id);
        let biomes = test_biomes(&chunk);
        let packet = CChunkData::new(&chunk, &biomes, true);
        // Only the top and bottom layers touch air. Unloaded side neighbors conceal the rest.
        let exposed = 2 * BlockPalette::SIZE.pow(2) as u16;
        let volume = BlockPalette::VOLUME as u16;
        for (decoy, counts) in [("air", (exposed, 0)), ("water", (volume, volume - exposed))] {
            let config = AntiXrayConfig {
                enabled: true,
                engine_mode: AntiXrayConfig::OBFUSCATE_LAYER,
                hidden_blocks: vec![decoy.into()],
                replacement_blocks: vec!["stone".into()],
                ..Default::default()
            };
            let rules = AntiXray::new(&config, &Dimension::OVERWORLD).unwrap();
            let mut mask = ProtectedChunk::new(&rules, &chunk, &LoadedChunks::default()).unwrap();
            let mut bytes = Vec::new();
            packet.write_sections(&mut bytes, Some(&mut mask)).unwrap();
            let mut section = bytes.as_slice();
            assert_eq!((section.get_u16(), section.get_u16()), counts, "{decoy}");
        }
    }

    #[test]
    fn chunk_data_all_versions() {
        let chunk = ChunkData::empty(0, 0);
        let biomes = test_biomes(&chunk);
        let packet = CChunkData::new(&chunk, &biomes, true);

        let versions = [JavaMinecraftVersion::V_26_4];

        for version in versions {
            let mut buf = Vec::new();
            let id = CChunkData::to_id(version);
            assert_ne!(id, -1, "Packet ID for version {version:?} must be valid");
            assert!(
                packet.write_packet_data(&mut buf, &version).is_ok(),
                "Failed to serialize chunk data for version {version:?}"
            );
            assert!(
                !buf.is_empty(),
                "Serialized buffer must not be empty for version {version:?}"
            );
        }
    }

    #[test]
    fn in_place_chunk_matches_streamed_packet_across_section_length_widths() {
        use pumpkin_data::Block;
        use pumpkin_world::chunk::ChunkSections;

        let mut chunk = ChunkData::empty(0, 0);
        chunk.section = ChunkSections::new(8, 0);
        let biomes = test_biomes(&chunk);
        let packet = CChunkData::new(&chunk, &biomes, true);
        let loaded = LoadedChunks::default();
        for count in [0, 1, 8] {
            for palette in chunk
                .section
                .block_sections
                .write()
                .unwrap()
                .iter_mut()
                .take(count)
            {
                palette.set(0, 0, 0, Block::STONE.default_state.id);
            }
            let mut streamed = Vec::new();
            streamed
                .write_var_int(&VarInt(CChunkData::to_id(CURRENT_MC_VERSION)))
                .unwrap();
            packet
                .write_packet_data(&mut streamed, &CURRENT_MC_VERSION)
                .unwrap();
            assert_eq!(packet.encode(&loaded, None).unwrap().0, streamed);
        }
    }

    #[test]
    fn populated_chunk_data_all_versions() {
        let chunk = ChunkData::empty(0, 0);
        chunk
            .section
            .set_block_absolute_y(0, 64, 0, pumpkin_data::Block::STONE.default_state.id);
        chunk
            .section
            .set_block_absolute_y(1, 64, 1, pumpkin_data::Block::DIRT.default_state.id);

        let mut nbt = pumpkin_nbt::compound::NbtCompound::new();
        nbt.put_string("id", "minecraft:chest".to_string());
        chunk.pending_block_entities.lock().unwrap().insert(
            pumpkin_util::math::position::BlockPos(pumpkin_util::math::vector3::Vector3::new(
                0, 64, 0,
            )),
            nbt,
        );

        let mut command = pumpkin_nbt::NbtCompound::new();
        command.put_string("id", "minecraft:command_block".to_owned());
        command.put_string("Command", "say private".to_owned());
        chunk.pending_block_entities.lock().unwrap().insert(
            pumpkin_util::math::position::BlockPos::new(2, 64, 2),
            command,
        );
        let biomes = test_biomes(&chunk);
        let packet = CChunkData::new(&chunk, &biomes, true);

        let versions = [JavaMinecraftVersion::V_26_4];

        for version in versions {
            let mut buf = Vec::new();
            let id = CChunkData::to_id(version);
            assert_ne!(id, -1, "Packet ID for version {version:?} must be valid");
            assert!(
                packet.write_packet_data(&mut buf, &version).is_ok(),
                "Failed to serialize populated chunk data for version {version:?}"
            );
            assert!(
                !buf.windows(b"say private".len())
                    .any(|bytes| bytes == b"say private")
            );
            assert!(
                !buf.is_empty(),
                "Serialized buffer must not be empty for version {version:?}"
            );
        }
    }
}
