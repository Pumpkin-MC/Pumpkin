use crate::{AuthenticationConfig, BookSizeConfig, CompressionConfig, PacketLimiterConfig};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::num::NonZero;
use toml_spanner::{Context, Failed, FromToml, Item};

/// Configuration for Java Edition client connections.
#[derive(Deserialize, Serialize, Clone, toml_spanner::Toml)]
#[serde(default)]
#[toml(ignore_unknown_fields, recoverable)]
pub struct JavaConfig {
    /// Whether Java Edition Clients are Accepted.
    #[toml(default = Self::default().enabled)]
    pub enabled: bool,
    /// The address and port to which the Java Edition server will bind.
    #[toml(default = Self::default().address, with = toml_spanner::helper::parse_string)]
    pub address: SocketAddr,
    /// Whether packet encryption is enabled. Required when online mode is enabled.
    #[toml(default = Self::default().encryption)]
    pub encryption: bool,
    /// Whether online mode is enabled. Requires valid Minecraft accounts.
    #[toml(default = Self::default().online_mode)]
    pub online_mode: bool,
    /// The maximum number of players allowed on the server. Specifying `0` disables the limit.
    #[toml(default = Self::default().max_players)]
    pub max_players: u32,
    /// The maximum view distance for players.
    #[toml(default = Self::default().view_distance, with = crate::toml_adapters::serde_value)]
    pub view_distance: NonZero<u8>,
    /// The maximum simulated view distance.
    #[toml(default = Self::default().simulation_distance, with = crate::toml_adapters::serde_value)]
    pub simulation_distance: NonZero<u8>,
    /// Time interval in seconds between keep-alive packets sent to Java clients.
    #[serde(
        alias = "keep-alive-time",
        alias = "keep_alive_interval",
        alias = "keep-alive-interval"
    )]
    #[toml(default = Self::default().keep_alive_time, alias = "keep-alive-time", alias = "keep_alive_interval", alias = "keep-alive-interval")]
    pub keep_alive_time: u64,
    /// Java Edition packet compression settings.
    #[toml(default = Self::default().compression)]
    pub compression: CompressionConfig,
    /// Message of the Day; the server's description displayed on the status screen.
    #[toml(default = Self::default().motd)]
    pub motd: String,
    /// Authentication settings for client connections.
    #[toml(default = Self::default().authentication)]
    pub authentication: AuthenticationConfig,
    /// Packet rate limiting settings.
    #[toml(default = Self::default().packet_limiter)]
    pub packet_limiter: PacketLimiterConfig,
    /// Byte limits for books edited by clients.
    #[toml(default = Self::default().book_size)]
    pub book_size: BookSizeConfig,
}

impl Default for JavaConfig {
    fn default() -> Self {
        let address = "0.0.0.0:25565"
            .parse()
            .unwrap_or_else(|_| std::net::SocketAddr::from(([0, 0, 0, 0], 25565)));
        let view_distance = NonZero::new(16).unwrap_or(NonZero::<u8>::MIN);
        let simulation_distance = NonZero::new(16).unwrap_or(NonZero::<u8>::MIN);
        Self {
            enabled: true,
            address,
            encryption: true,
            online_mode: true,
            max_players: 1000,
            view_distance,
            simulation_distance,
            keep_alive_time: 15,
            compression: CompressionConfig::default(),
            motd: "A blazingly fast Pumpkin server!".to_string(),
            authentication: AuthenticationConfig::default(),
            packet_limiter: PacketLimiterConfig::default(),
            book_size: BookSizeConfig::default(),
        }
    }
}

pub(crate) fn from_toml<'de>(
    ctx: &mut Context<'de>,
    item: &Item<'de>,
) -> Result<JavaConfig, Failed> {
    let mut config = JavaConfig::from_toml(ctx, item)?;
    let table = item.require_table(ctx)?;
    if config.online_mode
        && !config.encryption
        && table
            .get("online_mode")
            .is_none_or(|value| value.as_bool().is_none())
        && let Some(encryption) = table.get("encryption")
    {
        ctx.report_custom_error(
            "encryption must be enabled when online_mode defaults to true; using default encryption",
            encryption,
        );
        config.encryption = JavaConfig::default().encryption;
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_keep_alive_time() {
        let config = JavaConfig::default();
        assert_eq!(config.keep_alive_time, 15);
    }

    #[test]
    fn keep_alive_time_deserialization() {
        let toml_snake = r"
            keep_alive_time = 20
        ";
        let config: JavaConfig = toml::from_str(toml_snake).unwrap();
        assert_eq!(config.keep_alive_time, 20);

        let toml_kebab = r"
            keep-alive-time = 25
        ";
        let config: JavaConfig = toml::from_str(toml_kebab).unwrap();
        assert_eq!(config.keep_alive_time, 25);

        let toml_interval = r"
            keep_alive_interval = 30
        ";
        let config: JavaConfig = toml::from_str(toml_interval).unwrap();
        assert_eq!(config.keep_alive_time, 30);

        let toml_interval_kebab = r"
            keep-alive-interval = 35
        ";
        let config: JavaConfig = toml::from_str(toml_interval_kebab).unwrap();
        assert_eq!(config.keep_alive_time, 35);
    }
}
