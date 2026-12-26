// Last verified for v2259

use pumpkin_macros::packet;

use crate::{
    bedrock::types::{GatheringJoinInfo, TransferPlayerUIOptions},
    serial::PacketWrite,
};

/// Instructs the client to disconnect and reconnect to another server address and port.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/transfer-packet/>
#[packet(85)]
#[derive(PacketWrite)]
pub struct CTransfer {
    /// Destination server hostname or IP address.
    pub server_address: String,
    /// Destination server UDP port.
    pub server_port: u16,
    /// Whether the client should reload its local world context upon transferring.
    pub reload_world: bool,
    pub gatherings_configuration: Option<GatheringJoinInfo>,
    pub server_transfer_settings: Option<TransferPlayerUIOptions>,
}

impl CTransfer {
    /// Constructs a transfer packet with target server connection parameters.
    #[must_use]
    pub const fn new(server_address: String, server_port: u16, reload_world: bool) -> Self {
        Self {
            server_address,
            server_port,
            reload_world,
            gatherings_configuration: None,
            server_transfer_settings: None,
        }
    }
}
