//! `LEVEL_CHUNK_WITH_LIGHT`: heightmaps, block and biome sections, block entities, light.

use super::light;
use super::util::write_compound_nbt;
use pumpkin_data::packet::clientbound::play::LEVEL_CHUNK_WITH_LIGHT;
use pumpkin_protocol::ClientPacket;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::packet::MultiVersionJavaPacket;
use pumpkin_protocol::ser::{NetworkWriteExt, WritingError};
use pumpkin_util::math::position::get_local_cord;
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_world::chunk::ChunkData;
use pumpkin_world::chunk::palette::{NetworkPaletteRef, SectionBiomePalette};
use std::io::Write;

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
        write: impl Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        let mut sections_buf = Vec::with_capacity(32 * 1024);
        let mut packed_scratch = Vec::with_capacity(1024);
        self.write_packet_data_with_scratch(write, &mut sections_buf, &mut packed_scratch, version)
    }
}

impl<'a> CChunkData<'a> {
    /// Serializes the packet while reusing the section and bit-packing buffers across chunks.
    pub fn write_packet_data_with_scratch(
        &self,
        mut write: impl Write,
        sections_buf: &mut Vec<u8>,
        packed_scratch: &mut Vec<i64>,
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

        sections_buf.clear();
        {
            let block_sections =
                chunk.section.block_sections.read().map_err(|_| {
                    WritingError::Message("block_sections read lock poisoned".into())
                })?;
            for (section_index, block_palette) in block_sections.iter().enumerate() {
                sections_buf.write_i16_be(block_palette.non_air_block_count() as i16)?;
                sections_buf.write_i16_be(block_palette.liquid_block_count() as i16)?;
                {
                    let network = block_palette.convert_network_into(packed_scratch);
                    write_palette(
                        sections_buf,
                        network.bits_per_entry,
                        network.palette,
                        network.packed_data,
                        |state| state.as_u16().into(),
                    )?;
                }

                let biomes = self.biomes.get(section_index).ok_or_else(|| {
                    WritingError::Message(format!("no upscaled biomes for section {section_index}"))
                })?;
                {
                    let network = biomes.convert_network_into(packed_scratch);
                    write_palette(
                        sections_buf,
                        network.bits_per_entry,
                        network.palette,
                        network.packed_data,
                        |biome| biome.into(),
                    )?;
                }
            }
        }
        write.write_var_int(&sections_buf.len().try_into().map_err(|_| {
            WritingError::Message(format!(
                "{} is not representable as a VarInt!",
                sections_buf.len()
            ))
        })?)?;
        write.write_slice(&sections_buf)?;

        {
            let block_entities = chunk
                .pending_block_entities
                .lock()
                .map_err(|_| WritingError::Message("block_entities lock poisoned".into()))?;
            write.write_var_int(&VarInt(block_entities.len() as i32))?;
            for (pos, nbt) in block_entities.iter() {
                let local_xz =
                    ((get_local_cord(pos.0.x) & 0xF) << 4) | (get_local_cord(pos.0.z) & 0xF);

                write.write_u8(local_xz as u8)?;
                write.write_i16_be(pos.0.y as i16)?;

                let id = nbt.get_string("id").map_or(0, |id_str| {
                    let name = id_str.split(':').next_back().unwrap_or(id_str);
                    pumpkin_data::block_properties::BLOCK_ENTITY_TYPES
                        .iter()
                        .position(|&n| n == name)
                        .unwrap_or(0)
                });
                write.write_var_int(&VarInt(id as i32))?;

                let mut client_nbt = nbt.clone();
                for key in [
                    "id",
                    "x",
                    "y",
                    "z",
                    "LootTable",
                    "LootTableSeed",
                    "PumpkinCustomData",
                    "BukkitValues",
                ] {
                    client_nbt.child_tags.remove(key);
                }
                write_compound_nbt(&mut write, &client_nbt, *version)?;
            }
        }

        // Same masks as LIGHT_UPDATE, see `light::sky_light_masks`.
        light::write_chunk_light(chunk, self.has_skylight, &mut write, *version)
    }
}

/// One paletted container: bits per entry, palette, then the packed longs without a length.
fn write_palette<V: Copy>(
    buf: &mut Vec<u8>,
    bits_per_entry: u8,
    palette: NetworkPaletteRef<'_, V>,
    packed_data: &[i64],
    to_var_int: impl Fn(V) -> VarInt,
) -> Result<(), WritingError> {
    buf.push(bits_per_entry);
    match palette {
        NetworkPaletteRef::Single(registry_id) => buf.write_var_int(&to_var_int(registry_id))?,
        NetworkPaletteRef::Indirect(palette) => {
            buf.write_var_int(&VarInt(palette.len().try_into().map_err(|_| {
                WritingError::Message(format!(
                    "{} is not representable as a VarInt!",
                    palette.len()
                ))
            })?))?;
            for &registry_id in palette {
                buf.write_var_int(&to_var_int(registry_id))?;
            }
        }
        NetworkPaletteRef::Direct => {}
    }
    buf.reserve(packed_data.len() * size_of::<i64>());
    for &packed in packed_data {
        buf.extend_from_slice(&packed.to_be_bytes());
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
                !buf.is_empty(),
                "Serialized buffer must not be empty for version {version:?}"
            );
        }
    }
}
