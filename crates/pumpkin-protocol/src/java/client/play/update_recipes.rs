use crate::{
    ClientPacket, ServerPacket, VarInt,
    ser::{NetworkReadSliceExt, NetworkWriteExt, ReadingError, WritingError},
};
use pumpkin_data::packet::clientbound::play::UPDATE_RECIPES;
use pumpkin_macros::java_packet;
use pumpkin_util::version::JavaMinecraftVersion;

#[java_packet(UPDATE_RECIPES)]
pub struct CUpdateRecipes<'a> {
    pub raw_data: &'a [u8],
}

impl<'a> CUpdateRecipes<'a> {
    #[must_use]
    pub const fn new(raw_data: &'a [u8]) -> Self {
        Self { raw_data }
    }

    /// Encodes item property sets when no selectable stonecutting recipes are sent.
    pub fn encode_item_property_sets(
        item_sets: &[(&str, &[u16])],
    ) -> Result<Vec<u8>, WritingError> {
        let mut data = Vec::new();
        data.write_var_int(&VarInt(item_sets.len() as i32))?;
        for (id, items) in item_sets {
            data.write_string(id)?;
            data.write_var_int(&VarInt(items.len() as i32))?;
            for item in *items {
                data.write_var_int(&VarInt(i32::from(*item)))?;
            }
        }
        data.write_var_int(&VarInt(0))?;
        Ok(data)
    }
}

impl ClientPacket for CUpdateRecipes<'_> {
    fn write_packet_data(
        &self,
        mut write: impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        write.write_slice(self.raw_data)?;
        Ok(())
    }
}

impl<'a> ServerPacket<'a> for CUpdateRecipes<'a> {
    fn read(bytebuf: &mut &'a [u8], _version: &JavaMinecraftVersion) -> Result<Self, ReadingError> {
        let raw_data = bytebuf.read_remaining_slice_borrowed(usize::MAX)?;
        Ok(Self { raw_data })
    }
}

#[cfg(test)]
mod tests {
    use super::CUpdateRecipes;

    #[test]
    fn item_properties_write_a_registry_id_list_and_an_empty_stonecutter_list() {
        assert_eq!(
            CUpdateRecipes::encode_item_property_sets(&[("minecraft:test", &[35, 300])]).unwrap(),
            b"\x01\x0eminecraft:test\x02\x23\xac\x02\x00",
        );
    }
}
