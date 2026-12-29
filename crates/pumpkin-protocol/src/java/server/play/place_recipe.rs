use crate::{
    ServerPacket,
    ser::{NetworkReadExt, NetworkReadSliceExt, ReadingError},
};
use pumpkin_data::packet::serverbound::play::PLACE_RECIPE;
use pumpkin_macros::java_packet;
use pumpkin_util::version::JavaMinecraftVersion;

use crate::VarInt;

#[java_packet(PLACE_RECIPE)]
pub struct SPlaceRecipe {
    pub container_id: i8,
    pub recipe_display_id: VarInt,
    pub use_max_items: bool,
}

impl<'a> ServerPacket<'a> for SPlaceRecipe {
    fn read(bytebuf: &mut &'a [u8], version: &JavaMinecraftVersion) -> Result<Self, ReadingError> {
        if *version >= JavaMinecraftVersion::V_1_21_2 {
            let container_id = i8::try_from(bytebuf.get_container_id(version)?.0)
                .map_err(|_| ReadingError::Message("Invalid recipe container ID".into()))?;
            let recipe_display_id = bytebuf.get_var_int()?;
            let use_max_items = bytebuf.get_bool()?;
            Ok(Self {
                container_id,
                recipe_display_id,
                use_max_items,
            })
        } else if *version >= JavaMinecraftVersion::V_1_13 {
            let container_id = bytebuf.get_i8()?;
            let _recipe_key = bytebuf.get_str_borrowed()?;
            let use_max_items = bytebuf.get_bool()?;
            Ok(Self {
                container_id,
                recipe_display_id: VarInt(0),
                use_max_items,
            })
        } else {
            let container_id = bytebuf.get_i8()?;
            let recipe_display_id = bytebuf.get_var_int()?;
            let use_max_items = bytebuf.get_bool()?;
            Ok(Self {
                container_id,
                recipe_display_id,
                use_max_items,
            })
        }
    }
}

impl crate::ClientPacket for SPlaceRecipe {
    fn write_packet_data(
        &self,
        mut write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), crate::ser::WritingError> {
        use crate::ser::NetworkWriteExt;
        write.write_container_id(&VarInt(i32::from(self.container_id)), version)?;
        write.write_var_int(&self.recipe_display_id)?;
        write.write_bool(self.use_max_items)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClientPacket;

    #[test]
    fn recipe_container_id_does_not_wrap() -> Result<(), Box<dyn std::error::Error>> {
        let version = JavaMinecraftVersion::V_1_21_2;
        let mut valid = &[100, 0x80, 1, 1][..];
        let packet = SPlaceRecipe::read(&mut valid, &version)?;
        assert_eq!(packet.container_id, 100);
        assert_eq!(packet.recipe_display_id.0, 128);
        assert!(packet.use_max_items);
        let mut bytes = Vec::new();
        packet.write_packet_data(&mut bytes, &version)?;
        assert_eq!(bytes, [100, 0x80, 1, 1]);

        // VarInt 256 used to alias the player's own crafting grid (ID 0).
        let mut invalid = &[0x80, 2, 0, 0][..];
        assert!(SPlaceRecipe::read(&mut invalid, &version).is_err());
        Ok(())
    }
}
