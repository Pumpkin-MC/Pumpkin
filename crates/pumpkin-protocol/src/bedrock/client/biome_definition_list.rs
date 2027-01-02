use std::io::{Error, Write};

use pumpkin_data::bedrock_biome::{BIOME_DEFINITIONS, BiomeDefinitionData};
use pumpkin_macros::packet;

use crate::serial::{PacketWrite, write_list};

/// Sent by the server to synchronize all available biome definitions and properties with the client.
#[packet(122)]
pub struct CBiomeDefinitionList;

impl PacketWrite for CBiomeDefinitionList {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        write_list(writer, BIOME_DEFINITIONS.map_of_biome_names_to_data)?;
        write_list(writer, BIOME_DEFINITIONS.string_list)
    }
}

impl PacketWrite for BiomeDefinitionData {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.id.write(writer)?;
        self.temperature.write(writer)?;
        self.downfall.write(writer)?;
        self.foliage_snow.write(writer)?;
        self.depth.write(writer)?;
        self.scale.write(writer)?;
        self.map_water_color_argb.write(writer)?;
        self.rain.write(writer)?;
        // The tags are optional, but every vanilla biome has some.
        true.write(writer)?;
        write_list(writer, self.tags)?;
        // No `BiomeDefinitionChunkGenData`.
        false.write(writer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vanilla_definitions_start_with_known_bytes() {
        let mut encoded = Vec::new();
        CBiomeDefinitionList.write(&mut encoded).unwrap();
        // 90 biomes, then the name index, id, temperature and downfall of the first one.
        assert!(encoded.starts_with(&[90, 5, 0, 0xff, 0xff, 0, 0, 0, 0x3f, 0, 0, 0, 0x3f]));
    }
}
