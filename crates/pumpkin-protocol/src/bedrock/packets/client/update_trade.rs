// Last verified for v2259

use pumpkin_macros::packet;
use pumpkin_nbt::compound::NbtCompound;

use crate::{bedrock::types::ActorUniqueID, serial::PacketWrite};

/// Opens or refreshes a Bedrock merchant screen with its complete offer list.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/update-trade-packet/>
#[derive(PacketWrite)]
#[packet(80)]
pub struct CUpdateTrade {
    /// Window identifier of the active trade screen.
    pub container_id: u8,
    /// Window type identifier (typically 15 for villager trading).
    pub r#type: u8,
    /// Count of trading options available.
    #[serial(varint)]
    pub size: i32,
    /// Experience or progression tier of the trading merchant.
    #[serial(varint)]
    pub trader_tier: i32,
    /// Unique identifier of the merchant entity.
    pub entity_unique_id: ActorUniqueID,
    /// Unique entity identifier of the last player to interact with this merchant.
    pub last_trading_player: ActorUniqueID,
    /// Visible title displayed at the top of the trading interface.
    pub display_name: String,
    /// Whether to display the modern villager trading UI.
    pub use_new_trade_screen: bool,
    /// Whether offer pricing incorporates demand and supply economics.
    pub using_economy_trade: bool,
    /// Network NBT compound containing full recipe and trade offer definitions.
    pub data: NbtCompound,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Packet, serial::PacketWrite};

    #[test]
    fn update_trade_uses_current_packet_id_and_network_nbt() {
        assert_eq!(<CUpdateTrade as Packet>::PACKET_ID, 80);

        let mut offers = NbtCompound::new();
        offers.put_list("Recipes", Vec::new());
        let packet = CUpdateTrade {
            container_id: 1,
            r#type: 15,
            size: 0,
            trader_tier: 0,
            entity_unique_id: ActorUniqueID(-65),
            last_trading_player: ActorUniqueID(3),
            display_name: "Villager".to_string(),
            use_new_trade_screen: true,
            using_economy_trade: true,
            data: offers,
        };

        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();
        assert!(encoded.starts_with(&[1, 15, 0, 0, 0x81, 1, 6]));
        assert!(encoded.ends_with(&[0]));
    }
}
