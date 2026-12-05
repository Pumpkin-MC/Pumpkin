use serde::{Deserialize, Serialize};

/// Configuration for player-versus-player mechanics.
///
/// Controls whether PVP is enabled, combat effects, and player protections.
#[derive(Deserialize, Serialize, toml_spanner::Toml)]
#[serde(default)]
#[toml(ignore_unknown_fields, recoverable)]
pub struct PVPConfig {
    /// Whether PVP is enabled on the server.
    #[toml(default = Self::default().enabled)]
    pub enabled: bool,
    /// Whether to show the red hurt animation and FOV bobbing when hit.
    #[toml(default = Self::default().hurt_animation)]
    pub hurt_animation: bool,
    /// Whether players in creative mode are protected from PVP.
    #[toml(default = Self::default().protect_creative)]
    pub protect_creative: bool,
    /// Whether knockback from attacks is applied.
    #[toml(default = Self::default().knockback)]
    pub knockback: bool,
    /// Whether players swing their hand when attacking.
    #[toml(default = Self::default().swing)]
    pub swing: bool,
    /// Whether to use legacy 1.8 combat instead of the modern 1.9+ attack cooldown.
    ///
    /// With 1.8 combat, Java players attack at full damage with no cooldown penalty
    /// and no sweep attack, and Bedrock players keep their native spam-click.
    /// With 1.9+ combat, Bedrock players get a server-tracked attack cooldown:
    /// hits during the cooldown do scaled damage and the action bar shows the
    /// cooldown progress until it has fully recharged.
    pub combat_1_8: bool,
}

impl Default for PVPConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hurt_animation: true,
            protect_creative: true,
            knockback: true,
            swing: true,
            combat_1_8: false,
        }
    }
}
