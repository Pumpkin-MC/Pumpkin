use pumpkin_macros::packet;

use crate::{bedrock::client::start_game::GatheringJoinInfo, serial::PacketWrite};

/// Instructs the client to disconnect and reconnect to another server address and port.
#[derive(PacketWrite)]
#[packet(85)]
pub struct CTransfer {
    /// Destination server hostname or IP address.
    pub server_address: String,
    /// Destination server UDP port.
    pub server_port: u16,
    /// Whether the client should reload its local world context upon transferring.
    pub reload_world: bool,
    /// The gathering the destination belongs to.
    pub gathering: Option<GatheringJoinInfo>,
    /// Changes the screen shown during the transfer.
    pub ui_options: Option<TransferUiOptions>,
}

/// The transfer screen. Unset fields keep the client's default.
#[derive(Clone, Debug, Default, PartialEq, PacketWrite)]
pub struct TransferUiOptions {
    pub title_text: Option<String>,
    pub body_text: Option<String>,
    pub title_visible: Option<bool>,
    pub body_visible: Option<bool>,
    pub cancel_button_text: Option<String>,
    pub cancel_button_visible: Option<bool>,
    pub cancel_button_delay_seconds: Option<f32>,
}

impl CTransfer {
    /// Constructs a transfer packet with target server connection parameters.
    #[must_use]
    pub const fn new(server_address: String, server_port: u16, reload_world: bool) -> Self {
        Self {
            server_address,
            server_port,
            reload_world,
            gathering: None,
            ui_options: None,
        }
    }
}
