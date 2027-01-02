//! `LEVEL_CHUNK_WITH_LIGHT`: heightmaps, block and biome sections, block entities, light.

use super::light;
use super::util::write_compound_nbt;
use pumpkin_data::block_properties::{TrialSpawnerLikeProperties, TrialSpawnerState};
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
use std::io::Write;

/// Sent by the server to provide the client with the full data for a chunk.
///
/// This includes heightmaps, the actual block and biome data (organized into sections),
/// block entities (like signs or chests), and the light level information for both
/// sky and block light.
pub type CChunkData<'a> = ChunkPacket<'a, [SectionBiomePalette]>;
pub(in crate::net) type PackedChunk<'a> = ChunkPacket<'a, PackedBiomes>;

pub struct ChunkPacket<'a, B: ?Sized> {
    pub chunk: &'a ChunkData,
    pub biomes: &'a B,
    pub has_skylight: bool,
}

impl<B: ?Sized> MultiVersionJavaPacket for ChunkPacket<'_, B> {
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

// All supported Java versions use the same biome palette format.
pub(in crate::net) struct PackedBiomes {
    bytes: Box<[u8]>,
    ends: Box<[usize]>,
}

impl PackedBiomes {
    pub(in crate::net) fn encode(sections: &[SectionBiomePalette]) -> Result<Self, WritingError> {
        let mut bytes = Vec::new();
        let mut ends = Vec::with_capacity(sections.len());
        for section in sections {
            write_palette(&mut bytes, section.convert_network())?;
            ends.push(bytes.len());
        }
        Ok(Self {
            bytes: bytes.into_boxed_slice(),
            ends: ends.into_boxed_slice(),
        })
    }

    pub(in crate::net) fn size(&self) -> usize {
        self.bytes.len() + size_of_val(self.ends.as_ref())
    }
}

trait WriteBiomes {
    fn write_section(&self, index: usize, out: &mut Vec<u8>) -> Result<(), WritingError>;
}

fn missing_biomes(index: usize) -> WritingError {
    WritingError::Message(format!("no upscaled biomes for section {index}"))
}

impl WriteBiomes for PackedBiomes {
    fn write_section(&self, index: usize, out: &mut Vec<u8>) -> Result<(), WritingError> {
        let end = *self.ends.get(index).ok_or_else(|| missing_biomes(index))?;
        let start = if index == 0 { 0 } else { self.ends[index - 1] };
        out.extend_from_slice(&self.bytes[start..end]);
        Ok(())
    }
}

impl WriteBiomes for [SectionBiomePalette] {
    fn write_section(&self, index: usize, out: &mut Vec<u8>) -> Result<(), WritingError> {
        let palette = self.get(index).ok_or_else(|| missing_biomes(index))?;
        write_palette(out, palette.convert_network())
    }
}

impl<B: WriteBiomes + ?Sized> ClientPacket for ChunkPacket<'_, B> {
    fn write_packet_data(
        &self,
        mut write: impl Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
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

        // Snapshot NBT separately so the section and pending-entity locks never overlap.
        let mut entities_buf = Vec::new();
        let trials = self.write_block_entities(&mut entities_buf, *version)?;
        let mut sections_buf = Vec::new();
        {
            let block_sections =
                chunk.section.block_sections.read().map_err(|_| {
                    WritingError::Message("block_sections read lock poisoned".into())
                })?;
            for (section_index, block_palette) in block_sections.iter().enumerate() {
                sections_buf.write_i16_be(block_palette.non_air_block_count() as i16)?;
                sections_buf.write_i16_be(block_palette.liquid_block_count() as i16)?;
                write_palette(&mut sections_buf, block_palette.convert_network())?;

                self.biomes
                    .write_section(section_index, &mut sections_buf)?;
            }
            for mut trial in trials {
                if trial.is_active(&block_sections, chunk.section.min_y) {
                    trial.tag.put_long("next_mob_spawns_at", trial.next);
                }
                write_entry(
                    &mut entities_buf,
                    *version,
                    &trial.pos,
                    trial.id,
                    &trial.tag,
                )?;
            }
        }
        write.write_var_int(&sections_buf.len().try_into().map_err(|_| {
            WritingError::Message(format!(
                "{} is not representable as a VarInt!",
                sections_buf.len()
            ))
        })?)?;
        write.write_slice(&sections_buf)?;

        write.write_slice(&entities_buf)?;

        // Same masks as LIGHT_UPDATE, see `light::sky_light_masks`.
        light::write_chunk_light(chunk, self.has_skylight, &mut write, *version)
    }
}

impl<B: ?Sized> ChunkPacket<'_, B> {
    fn write_block_entities(
        &self,
        mut write: impl Write,
        version: JavaMinecraftVersion,
    ) -> Result<Vec<TrialSpawnerUpdate>, WritingError> {
        let chunk = self.chunk;
        let mut trials = Vec::new();
        {
            let block_entities = chunk
                .pending_block_entities
                .lock()
                .map_err(|_| WritingError::Message("block_entities lock poisoned".into()))?;
            write.write_var_int(&VarInt(block_entities.len() as i32))?;
            for (pos, nbt) in block_entities.iter() {
                let id = nbt.get_string("id").map_or(0, |id_str| {
                    let name = id_str.split(':').next_back().unwrap_or(id_str);
                    pumpkin_data::block_properties::BLOCK_ENTITY_TYPES
                        .iter()
                        .position(|&n| n == name)
                        .unwrap_or(0)
                });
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
                if matches!(
                    nbt.get_string("id"),
                    Some("vault" | crate::block::entities::vault::VaultBlockEntity::ID)
                ) {
                    let mut tag = NbtCompound::new();
                    tag.put_compound(
                        "shared_data",
                        nbt.get_compound("shared_data").cloned().unwrap_or_default(),
                    );
                    write_entry(&mut write, version, pos, id, &tag)?;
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
        Ok(trials)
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
    fn vault_chunk_only_exposes_shared_data() -> Result<(), Box<dyn std::error::Error>> {
        let chunk = ChunkData::empty(0, 0);
        let mut saved = NbtCompound::new();
        saved.put_string("id", "minecraft:vault".into());
        saved.put_compound("config", NbtCompound::new());
        saved.put_compound("server_data", NbtCompound::new());
        let mut shared = NbtCompound::new();
        shared.put_double("connected_particles_range", 7.0);
        saved.put_compound("shared_data", shared);
        chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(BlockPos::new(1, 64, 1), saved);
        let biomes = test_biomes(&chunk);
        let packet = CChunkData::new(&chunk, &biomes, true);
        let mut buf = Vec::new();
        packet.write_block_entities(&mut buf, JavaMinecraftVersion::V_26_4_1)?;
        let contains = |key: &[u8]| buf.windows(key.len()).any(|bytes| bytes == key);
        assert!(contains(b"shared_data"));
        assert!(contains(b"connected_particles_range"));
        assert!(!contains(b"server_data"));
        assert!(!contains(b"config"));
        Ok(())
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
