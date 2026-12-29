// Last verified for v2259

use pumpkin_data::bedrock_biome::{self as generated, BIOME_DEFINITIONS};

use pumpkin_macros::packet;

use crate::{bedrock::types::BiomeDefinitionData, serial::PacketWrite};

/// Sent by the server to synchronize all available biome definitions and properties with the client.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/biome-definition-list-packet/>
#[packet(122)]
#[derive(PacketWrite)]
pub struct CBiomeDefinitionList {
    // Official docs show this as `object`, and Endstone shows a u16 => BiomeDefinitionData map
    // In practice the wire format is just a list of key-value pairs. For simplicity,
    // we use a Vec here. This can be changed in the future if needed.
    pub map_of_biome_names_to_data: Vec<BiomeDefinitionEntry>,

    pub string_list: Vec<String>,
}

/// Newtype used for the items in `CBiomeDefinitionList.biomes`. Diverges from docs a bit (see note on field).
#[derive(PacketWrite)]
pub struct BiomeDefinitionEntry {
    pub index: u16,
    pub data: BiomeDefinitionData,
}

impl From<&generated::BiomeDefinitionList> for CBiomeDefinitionList {
    fn from(data: &generated::BiomeDefinitionList) -> Self {
        Self {
            map_of_biome_names_to_data: data
                .map_of_biome_names_to_data
                .iter()
                .map(|&(index, ref data)| BiomeDefinitionEntry {
                    index,
                    data: data.into(),
                })
                .collect(),
            string_list: data.string_list.iter().map(|s| (*s).into()).collect(),
        }
    }
}

impl CBiomeDefinitionList {
    pub fn vanilla() -> Self {
        (&BIOME_DEFINITIONS).into()
    }
}
