use std::sync::OnceLock;

use pumpkin_data::{Block, biome::Biome, fluid::Fluid, game_version::WORLD_VERSION};
use serde::Deserialize;

use crate::generation::structure::template::{BlockStateResolver, PaletteEntry};

#[derive(Deserialize)]
#[serde(untagged)]
enum LegacyBlock {
    Plain(String),
    WithProperties(String, Vec<(String, Vec<String>)>),
}

#[derive(Deserialize)]
struct LegacyRegistries {
    blocks: Vec<LegacyBlock>,
    biomes: Vec<String>,
    fluids: Vec<String>,
}

pub struct LegacyRemap {
    block_states: Box<[u16]>,
    blocks: Box<[u16]>,
    biomes: Box<[u8]>,
    fluids: Box<[u16]>,
}

impl LegacyRemap {
    #[expect(clippy::expect_used)]
    fn from_json(json: &str) -> Self {
        let registries: LegacyRegistries =
            serde_json::from_str(json).expect("legacy registry asset is valid");

        let mut block_states = Vec::new();
        let mut blocks = Vec::with_capacity(registries.blocks.len());
        for block in &registries.blocks {
            let (name, properties) = match block {
                LegacyBlock::Plain(name) => (name, &[][..]),
                LegacyBlock::WithProperties(name, properties) => (name, &properties[..]),
            };
            let current = Block::from_name(name).unwrap_or(&Block::AIR);
            blocks.push(current.id.as_u16());

            let state_count: usize = properties.iter().map(|(_, values)| values.len()).product();
            for index in 0..state_count {
                let mut remaining = index;
                let mut parts = Vec::with_capacity(properties.len());
                for (key, values) in properties.iter().rev() {
                    parts.push(format!("{key}={}", values[remaining % values.len()]));
                    remaining /= values.len();
                }
                parts.reverse();
                let entry = if parts.is_empty() {
                    PaletteEntry::new(name.clone())
                } else {
                    PaletteEntry::from_string(&format!("{name}[{}]", parts.join(",")))
                };
                let state = BlockStateResolver::resolve_simple(&entry)
                    .map_or(current.default_state.id, |state| state.id);
                block_states.push(state.as_u16());
            }
        }

        let biomes = registries
            .biomes
            .iter()
            .map(|name| Biome::from_name(name).map_or(0, |biome| biome.id))
            .collect();
        let fluids = registries
            .fluids
            .iter()
            .map(|name| {
                Fluid::from_registry_key(name.trim_start_matches("flowing_"))
                    .map_or(0, |fluid| fluid.id)
            })
            .collect();

        Self {
            block_states: block_states.into_boxed_slice(),
            blocks: blocks.into_boxed_slice(),
            biomes,
            fluids,
        }
    }

    #[must_use]
    pub fn block_state(&self, id: u16) -> u16 {
        self.block_states.get(id as usize).copied().unwrap_or(0)
    }

    #[must_use]
    pub fn block(&self, id: u16) -> u16 {
        self.blocks.get(id as usize).copied().unwrap_or(0)
    }

    #[must_use]
    pub fn biome(&self, id: u8) -> u8 {
        self.biomes.get(id as usize).copied().unwrap_or(0)
    }

    #[must_use]
    pub fn fluid(&self, id: u16) -> u16 {
        self.fluids.get(id as usize).copied().unwrap_or(0)
    }
}

const LEGACY_FILES: &[(i32, &str)] = &[
    (5023, include_str!("../../../../../assets/legacy/5023.json")),
    (5136, include_str!("../../../../../assets/legacy/5136.json")),
];

static REMAPS: [OnceLock<LegacyRemap>; LEGACY_FILES.len()] =
    [const { OnceLock::new() }; LEGACY_FILES.len()];

#[derive(Deserialize)]
struct LegacyName {
    name: String,
}

#[must_use]
pub fn is_supported(data_version: i32) -> bool {
    LEGACY_FILES
        .iter()
        .any(|&(version, _)| version == data_version)
}

#[must_use]
pub fn version_name(data_version: i32) -> Option<String> {
    let &(_, json) = LEGACY_FILES
        .iter()
        .find(|&&(version, _)| version == data_version)?;
    serde_json::from_str::<LegacyName>(json)
        .ok()
        .map(|legacy| legacy.name)
}

#[must_use]
pub fn supported_versions() -> Vec<(i32, String)> {
    LEGACY_FILES
        .iter()
        .filter_map(|&(version, _)| Some((version, version_name(version)?)))
        .collect()
}

#[must_use]
pub fn remap_for(data_version: i32) -> Option<&'static LegacyRemap> {
    if data_version == WORLD_VERSION {
        return None;
    }
    let index = LEGACY_FILES
        .iter()
        .position(|&(version, _)| version == data_version)?;
    Some(REMAPS[index].get_or_init(|| LegacyRemap::from_json(LEGACY_FILES[index].1)))
}

#[cfg(test)]
mod tests {
    use pumpkin_data::block_properties::JukeboxLikeProperties;

    use super::*;

    #[test]
    fn remaps_26_3_registries() {
        let remap = remap_for(5023).expect("26.3 remap");

        assert_eq!(remap.block_state(1), Block::STONE.default_state.id.as_u16());
        assert_eq!(remap.block(1), Block::STONE.id.as_u16());
        assert_eq!(
            remap.block_state(8599),
            Block::CACTUS.default_state.id.as_u16()
        );

        let jukebox = JukeboxLikeProperties::from_state_id(pumpkin_data::BlockStateId::new_or_air(
            remap.block_state(8633),
        ));
        assert!(jukebox.has_record);
        assert!(!jukebox.playlist_mode);

        assert_eq!(remap.biome(27), Biome::ICE_SPIKES.id);
        assert_eq!(remap.fluid(1), Fluid::WATER.id);
        assert_eq!(remap.fluid(2), Fluid::WATER.id);
        assert_eq!(remap.fluid(4), Fluid::LAVA.id);
    }

    #[test]
    fn current_version_has_a_legacy_file() {
        let current = LEGACY_FILES
            .iter()
            .find(|&&(version, _)| version == WORLD_VERSION)
            .unwrap_or_else(|| {
                panic!(
                    "add assets/legacy/{WORLD_VERSION}.json (written by pumpkin-codegen) to LEGACY_FILES"
                )
            });
        assert!(remap_for(WORLD_VERSION).is_none());
        assert!(version_name(WORLD_VERSION).is_some());
        assert_eq!(version_name(5023).as_deref(), Some("26.3"));

        let remap = LegacyRemap::from_json(current.1);
        for id in 0..pumpkin_data::BlockId::COUNT {
            let block = Block::from_id(pumpkin_data::BlockId::new(id).unwrap());
            for state in block.states {
                let id = state.id.as_u16();
                assert_eq!(remap.block_state(id), id, "{} state {id}", block.name);
            }
            assert_eq!(remap.block(block.id.as_u16()), block.id.as_u16());
        }
    }

    #[test]
    fn unchanged_26_3_blocks_keep_their_state_offsets() {
        let remap = remap_for(5023).expect("26.3 remap");
        let registries: LegacyRegistries =
            serde_json::from_str(include_str!("../../../../../assets/legacy/5023.json")).unwrap();

        let mut old_id = 0u16;
        for block in &registries.blocks {
            let (name, properties) = match block {
                LegacyBlock::Plain(name) => (name, &[][..]),
                LegacyBlock::WithProperties(name, properties) => (name, &properties[..]),
            };
            let count = properties
                .iter()
                .map(|(_, values)| values.len())
                .product::<usize>();
            let current = Block::from_name(name).expect("26.3 block exists in 26.4");
            if current.states.len() == count {
                for offset in 0..count as u16 {
                    assert_eq!(
                        remap.block_state(old_id + offset),
                        current.states[0].id.as_u16() + offset,
                        "{name} state {offset}"
                    );
                }
            }
            old_id += count as u16;
        }
    }
}
