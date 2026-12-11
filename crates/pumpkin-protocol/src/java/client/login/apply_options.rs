use pumpkin_data::packet::clientbound::login::APPLY_OPTIONS;
use pumpkin_macros::java_packet;
use pumpkin_util::version::JavaMinecraftVersion;

use crate::ClientPacket;
use crate::ser::{NetworkReadExt, NetworkWriteExt, ReadingError, WritingError};

pub const FLAG_ENCRYPTION: u8 = 1;
pub const FLAG_COMPRESSION: u8 = 2;

#[java_packet(APPLY_OPTIONS)]
pub struct CApplyOptions {
    pub options: u8,
}

impl CApplyOptions {
    #[must_use]
    pub const fn new(options: u8) -> Self {
        Self { options }
    }
}

impl ClientPacket for CApplyOptions {
    fn write_packet_data(
        &self,
        mut write: impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        write.write_u8(self.options)
    }
}

impl<'a> crate::ServerPacket<'a> for CApplyOptions {
    fn read(read: &mut &'a [u8], _version: &JavaMinecraftVersion) -> Result<Self, ReadingError> {
        Ok(Self {
            options: read.get_u8()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_encryption_is_a_single_flag_byte() {
        let mut buf = Vec::new();
        CApplyOptions::new(FLAG_ENCRYPTION)
            .write_packet_data(&mut buf, &JavaMinecraftVersion::V_26_4)
            .unwrap();
        assert_eq!(buf, [0x01]);
    }
}
