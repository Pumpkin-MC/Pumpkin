use std::collections::HashMap;

use serde::{Deserialize, Deserializer, Serialize};
use tracing::warn;

use crate::{chunk::ChunkConfig, lighting::LightingEngineConfig};

/// Configuration for world and level-specific settings.
#[derive(Deserialize, Serialize, Clone, toml_spanner::Toml)]
#[toml(ignore_unknown_fields, recoverable)]
pub struct LevelConfig {
    /// Configuration for chunk behaviour and management.
    #[toml(default = Self::default().chunk)]
    pub chunk: ChunkConfig,
    /// Configuration for lighting engine propagation mode.
    #[serde(default)]
    #[toml(default = Self::default().lighting)]
    pub lighting: LightingEngineConfig,
    /// Hides enclosed blocks in outgoing Java chunk packets.
    #[serde(default)]
    #[toml(default)]
    pub anti_xray: AntiXrayConfig,
    /// Number of ticks between autosave checks. If 0, autosave is disabled.
    #[serde(default = "default_autosave_ticks")]
    #[toml(default = Self::default().autosave_ticks)]
    pub autosave_ticks: u64,
    /// Margins for ticking entities in parallel islands.
    #[serde(default)]
    #[toml(default = Self::default().entity_islands)]
    pub entity_islands: EntityIslandsConfig,
    /// Threads that read and write region files; 0 picks the core count, at least 16.
    /// Raise it for storage with high latency, such as network volumes.
    #[serde(default)]
    #[toml(default = Self::default().chunk_io_threads)]
    pub chunk_io_threads: usize,
    // TODO: More options
}

/// Anti-Xray settings for the Java chunk view.
#[derive(Deserialize, Serialize, Clone, PartialEq, Eq, toml_spanner::Toml)]
#[serde(default)]
#[toml(ignore_unknown_fields, recoverable)]
pub struct AntiXrayConfig {
    /// Whether to hide enclosed blocks.
    #[toml(default)]
    pub enabled: bool,
    /// Mode 1 uses natural stone. Modes 2 and 3 choose a random decoy per block or per horizontal layer.
    #[toml(default = Self::HIDE)]
    pub engine_mode: u8,
    /// Exclusive upper Y limit, rounded down to a multiple of 16.
    #[toml(default = Self::default().max_block_height)]
    pub max_block_height: i32,
    /// Zero disables neighbor updates. Both 1 and 2 update only face neighbors whose exposure changes.
    #[toml(default = Self::default().update_radius)]
    pub update_radius: i32,
    /// Whether lava source blocks conceal adjacent blocks.
    #[toml(default)]
    pub lava_obscures: bool,
    /// Whether to check the player's Anti-Xray bypass permission.
    #[toml(default)]
    pub use_permission: bool,
    /// Blocks to hide. In modes 2 and 3 their default states also serve as decoys.
    /// Repeated names increase the weight. Block entities cannot be decoys.
    #[toml(default = Self::default().hidden_blocks)]
    pub hidden_blocks: Vec<String>,
    /// Additional blocks to replace in modes 2 and 3, including block entities.
    #[toml(default = Self::default().replacement_blocks)]
    pub replacement_blocks: Vec<String>,
    /// Per-dimension settings, e.g. `[world.anti_xray.overrides."minecraft:the_nether"]`.
    #[toml(default)]
    pub overrides: HashMap<String, AntiXrayOverride>,
}

impl Default for AntiXrayConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            engine_mode: Self::HIDE,
            max_block_height: 64,
            update_radius: 2,
            lava_obscures: false,
            use_permission: false,
            hidden_blocks: [
                "copper_ore",
                "deepslate_copper_ore",
                "raw_copper_block",
                "gold_ore",
                "deepslate_gold_ore",
                "iron_ore",
                "deepslate_iron_ore",
                "raw_iron_block",
                "coal_ore",
                "deepslate_coal_ore",
                "lapis_ore",
                "deepslate_lapis_ore",
                "mossy_cobblestone",
                "obsidian",
                "chest",
                "diamond_ore",
                "deepslate_diamond_ore",
                "redstone_ore",
                "deepslate_redstone_ore",
                "clay",
                "emerald_ore",
                "deepslate_emerald_ore",
                "ender_chest",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            replacement_blocks: ["stone", "oak_planks", "deepslate"]
                .map(String::from)
                .into(),
            overrides: HashMap::new(),
        }
    }
}

/// Omitted fields inherit the server's Anti-Xray settings.
#[derive(Deserialize, Serialize, Clone, Default, PartialEq, Eq, toml_spanner::Toml)]
#[serde(default)]
#[toml(ignore_unknown_fields, recoverable)]
pub struct AntiXrayOverride {
    /// Enable or disable Anti-Xray in this dimension.
    #[toml(default)]
    pub enabled: Option<bool>,
    /// Engine mode in this dimension.
    #[toml(default)]
    pub engine_mode: Option<u8>,
    /// Exclusive upper Y limit.
    #[toml(default)]
    pub max_block_height: Option<i32>,
    /// Radius of nearby block reveals.
    #[toml(default)]
    pub update_radius: Option<i32>,
    /// Whether lava sources conceal adjacent blocks.
    #[toml(default)]
    pub lava_obscures: Option<bool>,
    /// Whether to check bypass permissions.
    #[toml(default)]
    pub use_permission: Option<bool>,
    /// Replaces the entire hidden block list for this dimension.
    #[toml(default)]
    pub hidden_blocks: Option<Vec<String>>,
    /// Replaces the entire replacement block list for this dimension.
    #[toml(default)]
    pub replacement_blocks: Option<Vec<String>>,
}

impl AntiXrayConfig {
    /// Replace hidden blocks with the dimension's natural stone.
    pub const HIDE: u8 = 1;
    /// Choose a random decoy for each enclosed target.
    pub const OBFUSCATE: u8 = 2;
    /// Choose one random decoy per horizontal layer of a chunk.
    pub const OBFUSCATE_LAYER: u8 = 3;

    /// Resolves settings for a namespaced dimension ID when loading a world.
    #[must_use]
    pub fn for_dimension(&self, dimension: &str) -> Self {
        let inherited = AntiXrayOverride::default();
        let settings = self.overrides.get(dimension).unwrap_or(&inherited);
        let engine_mode = match settings.engine_mode.unwrap_or(self.engine_mode) {
            mode @ (Self::HIDE | Self::OBFUSCATE | Self::OBFUSCATE_LAYER) => mode,
            mode => {
                warn!("Invalid Anti-Xray engine mode {mode} for {dimension}, using mode 1");
                Self::HIDE
            }
        };
        Self {
            enabled: settings.enabled.unwrap_or(self.enabled),
            engine_mode,
            max_block_height: settings.max_block_height.unwrap_or(self.max_block_height),
            update_radius: settings.update_radius.unwrap_or(self.update_radius),
            lava_obscures: settings.lava_obscures.unwrap_or(self.lava_obscures),
            use_permission: settings.use_permission.unwrap_or(self.use_permission),
            hidden_blocks: settings
                .hidden_blocks
                .as_ref()
                .unwrap_or(&self.hidden_blocks)
                .clone(),
            replacement_blocks: settings
                .replacement_blocks
                .as_ref()
                .unwrap_or(&self.replacement_blocks)
                .clone(),
            overrides: HashMap::new(),
        }
    }
}

/// Safety margins for ticking entities in parallel islands. Lower values tick more entities in
/// parallel but can let interactions run out of tick order.
#[derive(Deserialize, Serialize, Clone, Copy, toml_spanner::Toml)]
#[serde(default)]
#[toml(ignore_unknown_fields, recoverable)]
pub struct EntityIslandsConfig {
    /// Blocks an entity whose tick is not audited can reach beyond its follow range.
    #[serde(deserialize_with = "EntityIslandsConfig::deserialize_unaudited_reach")]
    #[toml(default = Self::default().unaudited_reach, with = unaudited_reach)]
    pub unaudited_reach: f64,
    /// Blocks a hit from such an entity can throw an audited one in a tick. Raise it for TNT
    /// cannons.
    #[serde(deserialize_with = "EntityIslandsConfig::deserialize_knockback_reach")]
    #[toml(default = Self::default().knockback_reach, with = knockback_reach)]
    pub knockback_reach: f64,
}

impl EntityIslandsConfig {
    fn deserialize_unaudited_reach<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<f64, D::Error> {
        deserialize_margin(deserializer, Self::default().unaudited_reach)
    }

    fn deserialize_knockback_reach<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<f64, D::Error> {
        deserialize_margin(deserializer, Self::default().knockback_reach)
    }
}

fn deserialize_margin<'de, D: Deserializer<'de>>(
    deserializer: D,
    fallback: f64,
) -> Result<f64, D::Error> {
    let value = f64::deserialize(deserializer)?;
    Ok(if value.is_finite() {
        value.max(0.0)
    } else {
        fallback
    })
}

impl Default for EntityIslandsConfig {
    fn default() -> Self {
        Self {
            unaudited_reach: 16.0,
            knockback_reach: 4.0,
        }
    }
}

const fn default_autosave_ticks() -> u64 {
    6000 // Default to 5 minutes at 20 TPS
}

impl Default for LevelConfig {
    fn default() -> Self {
        Self {
            chunk: ChunkConfig::default(),
            lighting: LightingEngineConfig::default(),
            anti_xray: AntiXrayConfig::default(),
            autosave_ticks: default_autosave_ticks(),
            entity_islands: EntityIslandsConfig::default(),
            chunk_io_threads: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anti_xray_overrides_inherit_omitted_fields_but_respect_empty_lists() {
        let source = r#"
            [world.anti_xray]
            enabled = true
            engine_mode = 2
            hidden_blocks = ["diamond_ore"]
            replacement_blocks = ["stone"]
            [world.anti_xray.overrides."minecraft:overworld"]
            engine_mode = 3
            [world.anti_xray.overrides."minecraft:the_nether"]
            max_block_height = 128
            hidden_blocks = []
            replacement_blocks = ["netherrack"]
            [world.anti_xray.overrides."minecraft:the_end"]
            engine_mode = 255
        "#;
        let (config, _, diagnostics) = crate::parse_configuration::<crate::PumpkinConfig>(
            source,
            std::path::Path::new("pumpkin.toml"),
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let anti_xray = config.advanced.world.anti_xray;
        let nether = anti_xray.for_dimension("minecraft:the_nether");
        assert!(nether.enabled);
        assert_eq!(nether.engine_mode, AntiXrayConfig::OBFUSCATE);
        assert_eq!(nether.max_block_height, 128);
        assert!(nether.hidden_blocks.is_empty());
        assert_eq!(nether.replacement_blocks, ["netherrack"]);
        let overworld = anti_xray.for_dimension("minecraft:overworld");
        assert_eq!(overworld.engine_mode, AntiXrayConfig::OBFUSCATE_LAYER);
        assert_eq!(overworld.hidden_blocks, ["diamond_ore"]);
        assert_eq!(overworld.replacement_blocks, ["stone"]);
        let end = anti_xray.for_dimension("minecraft:the_end");
        assert_eq!(end.engine_mode, AntiXrayConfig::HIDE);
    }

    #[test]
    fn default_level_config_enables_autosave() {
        assert_eq!(LevelConfig::default().autosave_ticks, 6000);
    }

    #[test]
    fn generated_config_round_trip_keeps_autosave_enabled() {
        let generated = toml::to_string(&LevelConfig::default()).unwrap();
        let reloaded: LevelConfig = toml::from_str(&generated).unwrap();
        assert_eq!(reloaded.autosave_ticks, 6000);
    }

    #[test]
    fn an_explicit_zero_still_disables_autosave() {
        let disabled = LevelConfig {
            autosave_ticks: 0,
            ..LevelConfig::default()
        };
        let generated = toml::to_string(&disabled).unwrap();
        let reloaded: LevelConfig = toml::from_str(&generated).unwrap();
        assert_eq!(reloaded.autosave_ticks, 0);
    }
}

mod unaudited_reach {
    pub fn from_toml<'de>(
        ctx: &mut toml_spanner::Context<'de>,
        item: &toml_spanner::Item<'de>,
    ) -> Result<f64, toml_spanner::Failed> {
        super::toml_margin(
            ctx,
            item,
            super::EntityIslandsConfig::default().unaudited_reach,
        )
    }
}

mod knockback_reach {
    pub fn from_toml<'de>(
        ctx: &mut toml_spanner::Context<'de>,
        item: &toml_spanner::Item<'de>,
    ) -> Result<f64, toml_spanner::Failed> {
        super::toml_margin(
            ctx,
            item,
            super::EntityIslandsConfig::default().knockback_reach,
        )
    }
}

fn toml_margin<'de>(
    ctx: &mut toml_spanner::Context<'de>,
    item: &toml_spanner::Item<'de>,
    fallback: f64,
) -> Result<f64, toml_spanner::Failed> {
    let value = <f64 as toml_spanner::FromToml>::from_toml(ctx, item)?;
    Ok(if value.is_finite() {
        value.max(0.0)
    } else {
        fallback
    })
}
