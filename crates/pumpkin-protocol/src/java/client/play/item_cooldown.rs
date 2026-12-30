use pumpkin_data::packet::clientbound::play::COOLDOWN;

use crate::codec::var_int::VarInt;
use pumpkin_macros::java_packet;

use crate::ClientPacket;
use crate::ser::NetworkWriteExt;
use pumpkin_util::version::JavaMinecraftVersion;

#[java_packet(COOLDOWN)]
pub struct CItemCooldown {
    pub group: String,
    pub cooldown: VarInt,
}

impl CItemCooldown {
    /// Packet ID on protocols whose cooldown payload names a group.
    #[must_use]
    pub const fn group_packet_id(version: JavaMinecraftVersion) -> Option<i32> {
        use JavaMinecraftVersion as V;
        // Historical play IDs: https://github.com/Pumpkin-MC/pumpkin-java-multiversion/blob/949075e53084f491f892d54b023ede2dc0991708/src/legacy/generated_ids.rs#L803-L807
        Some(match version {
            V::V_1_21_2 | V::V_1_21_4 => 0x17,
            V::V_1_21_5
            | V::V_1_21_6
            | V::V_1_21_7
            | V::V_1_21_9
            | V::V_1_21_11
            | V::V_26_1
            | V::V_26_2
            | V::V_26_3 => 0x16,
            V::V_26_4 | V::V_26_4_1 => COOLDOWN.0,
            // Earlier clients expect a numeric item ID. The translator only remaps
            // the packet ID and would forward an incompatible string group.
            // The server still enforces the group cooldown for those clients.
            _ => return None,
        })
    }

    #[must_use]
    pub const fn new(group: String, cooldown: VarInt) -> Self {
        Self { group, cooldown }
    }
}

impl ClientPacket for CItemCooldown {
    fn write_packet_data(
        &self,
        mut write: impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), crate::ser::WritingError> {
        write.write_string(&self.group)?;
        write.write_var_int(&self.cooldown)?;
        Ok(())
    }
}
