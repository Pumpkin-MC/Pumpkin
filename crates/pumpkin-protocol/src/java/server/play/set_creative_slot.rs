use pumpkin_data::packet::serverbound::play::SET_CREATIVE_MODE_SLOT;
use pumpkin_macros::java_packet;
use pumpkin_util::version::JavaMinecraftVersion;

use crate::{
    ServerPacket,
    codec::{item_stack_seralizer::ItemStackSerializer, synced_registries::SyncedRegistries},
    ser::{NetworkReadExt, ReadingError},
};

#[java_packet(SET_CREATIVE_MODE_SLOT)]
pub struct SSetCreativeSlot {
    pub slot: i16,
    pub clicked_item: ItemStackSerializer<'static>,
}

impl SSetCreativeSlot {
    #[must_use]
    pub const fn new(slot: i16, clicked_item: ItemStackSerializer<'static>) -> Self {
        Self { slot, clicked_item }
    }

    pub fn read_with_registries(
        mut read: &mut &[u8],
        version: &JavaMinecraftVersion,
        registries: &SyncedRegistries,
    ) -> Result<Self, ReadingError> {
        let slot = if *version >= JavaMinecraftVersion::V_1_20_5 {
            read.get_u16_be()? as i16
        } else {
            read.get_i16_be()?
        };
        let clicked_item = if *version >= JavaMinecraftVersion::V_1_21_5 {
            ItemStackSerializer::read_length_prefixed_optional_with_registries(
                &mut read, registries,
            )?
        } else {
            ItemStackSerializer::read(&mut read)?
        };
        Ok(Self { slot, clicked_item })
    }
}

impl<'a> ServerPacket<'a> for SSetCreativeSlot {
    fn read(read: &mut &'a [u8], version: &JavaMinecraftVersion) -> Result<Self, ReadingError> {
        Self::read_with_registries(read, version, &SyncedRegistries::server())
    }
}

impl crate::ClientPacket for SSetCreativeSlot {
    fn write_packet_data(
        &self,
        mut write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), crate::ser::WritingError> {
        use crate::ser::NetworkWriteExt;
        write.write_i16_be(self.slot)?;
        if *version >= JavaMinecraftVersion::V_1_21_5 {
            self.clicked_item
                .write_length_prefixed_with_version(&mut write, version)?;
        } else {
            self.clicked_item.write_with_version(&mut write, version)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::banner_pattern::BannerPattern;
    use pumpkin_data::data_component::DataComponent;
    use pumpkin_data::data_component_impl::BannerPatternsImpl;
    use pumpkin_data::item::Item;
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_data::registry::{Registry, RegistryEntryData};

    use super::*;
    use crate::VarInt;
    use crate::ser::NetworkWriteExt;

    fn banner_slot_packet(pattern_holder: i32) -> Vec<u8> {
        let mut component = Vec::new();
        component.write_var_int(&VarInt(1)).unwrap();
        component.write_var_int(&VarInt(pattern_holder)).unwrap();
        component.write_var_int(&VarInt(9)).unwrap();

        let mut packet = vec![0, 36];
        packet.write_var_int(&VarInt(1)).unwrap();
        packet
            .write_var_int(&VarInt(i32::from(Item::WHITE_BANNER.id)))
            .unwrap();
        packet.write_var_int(&VarInt(1)).unwrap();
        packet.write_var_int(&VarInt(0)).unwrap();
        packet
            .write_var_int(&VarInt(i32::from(DataComponent::BannerPatterns.to_id())))
            .unwrap();
        packet
            .write_var_int(&VarInt(component.len() as i32))
            .unwrap();
        packet.extend_from_slice(&component);
        packet
    }

    #[test]
    fn written_packet_reads_back_unchanged() {
        let mut stack = pumpkin_data::item_stack::ItemStack::new(1, &Item::WHITE_BANNER);
        stack.set_data_component(BannerPatternsImpl {
            layers: vec![pumpkin_data::data_component_impl::BannerPatternLayer {
                pattern: BannerPattern::all()[1].asset_id().to_string(),
                color: pumpkin_data::dye_color::DyeColor::Red,
            }],
        });
        let mut bytes = Vec::new();
        crate::ClientPacket::write_packet_data(
            &SSetCreativeSlot::new(36, ItemStackSerializer::from(stack.clone())),
            &mut bytes,
            &CURRENT_MC_VERSION,
        )
        .unwrap();

        let mut read = bytes.as_slice();
        let decoded = SSetCreativeSlot::read_with_registries(
            &mut read,
            &CURRENT_MC_VERSION,
            &SyncedRegistries::vanilla(),
        )
        .unwrap();
        assert!(read.is_empty());
        assert_eq!(decoded.slot, 36);
        assert!(
            decoded
                .clicked_item
                .0
                .are_items_and_components_equal(&stack)
        );
    }

    #[test]
    fn an_advertised_custom_banner_pattern_is_accepted() {
        let mut registries = Registry::get_synced(CURRENT_MC_VERSION);
        registries
            .iter_mut()
            .find(|registry| registry.registry_id == "minecraft:banner_pattern")
            .unwrap()
            .registry_entries
            .push(RegistryEntryData {
                entry_id: "example:crest".to_string(),
                data: None,
            });
        let registries = SyncedRegistries::new(&registries);
        let packet = banner_slot_packet(BannerPattern::all().len() as i32 + 1);

        let decoded = SSetCreativeSlot::read_with_registries(
            &mut packet.as_slice(),
            &CURRENT_MC_VERSION,
            &registries,
        )
        .unwrap();
        let patterns = decoded
            .clicked_item
            .0
            .get_data_component::<BannerPatternsImpl>()
            .unwrap();
        assert_eq!(patterns.layers[0].pattern, "example:crest");

        assert!(
            SSetCreativeSlot::read_with_registries(
                &mut packet.as_slice(),
                &CURRENT_MC_VERSION,
                &SyncedRegistries::vanilla(),
            )
            .is_err()
        );
    }
}
