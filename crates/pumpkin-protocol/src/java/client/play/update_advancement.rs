use crate::codec::item_stack_seralizer::ItemStackTemplateSerializer;
use crate::codec::var_int::VarInt;
use pumpkin_data::advancement_data::AdvancementProgressData;
use pumpkin_data::advancement_definition::AdvancementDefinition;
use pumpkin_data::packet::clientbound::play::UPDATE_ADVANCEMENTS;
use pumpkin_macros::java_packet;
use pumpkin_util::identifier::Identifier;
use std::sync::Arc;

use crate::ClientPacket;
use crate::ser::NetworkWriteExt;
use pumpkin_util::version::JavaMinecraftVersion;

#[java_packet(UPDATE_ADVANCEMENTS)]
#[allow(unused)]
pub struct CUpdateAdvancements {
    pub reset: bool,
    pub added: Vec<Arc<AdvancementDefinition>>,
    pub removed: Vec<Identifier>,
    pub progress: Vec<AdvancementProgressData>,
    pub show_advancements: bool,
}

impl CUpdateAdvancements {
    #[must_use]
    #[allow(unused)]
    pub const fn new(
        reset: bool,
        added: Vec<Arc<AdvancementDefinition>>,
        progress: Vec<AdvancementProgressData>,
        removed: Vec<Identifier>,
        show_advancements: bool,
    ) -> Self {
        Self {
            reset,
            added,
            removed,
            progress,
            show_advancements,
        }
    }
}

impl ClientPacket for CUpdateAdvancements {
    fn write_packet_data(
        &self,
        mut write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), crate::ser::WritingError> {
        write.write_bool(self.reset)?;

        write.write_var_int(&VarInt(self.added.len() as i32))?;
        for adv in &self.added {
            write.write_string(&adv.id.to_string())?;

            let has_parent = adv.parent.is_some();
            write.write_bool(has_parent)?;
            if let Some(ref p) = adv.parent {
                write.write_string(&p.to_string())?;
            }

            let has_display = adv.display.is_some();
            write.write_bool(has_display)?;
            if let Some(display) = &adv.display {
                write.write_component(&display.title, version)?;
                write.write_component(&display.description, version)?;

                // Item icon
                ItemStackTemplateSerializer::from(
                    display
                        .icon
                        .to_item_stack()
                        .map_err(crate::ser::WritingError::Message)?,
                )
                .write_with_version(&mut write, version)?;

                write.write_var_int(&VarInt(display.frame as i32))?;
                let flags = (display.background.is_some() as i32)
                    | ((display.show_toast as i32) << 1)
                    | ((display.hidden as i32) << 2);
                write.write_i32_be(flags)?;
                if let Some(bg) = &display.background {
                    write.write_string(&bg.to_string())?;
                }
                if *version < JavaMinecraftVersion::V_26_3 {
                    write.write_f32_be(adv.position.0)?;
                    write.write_f32_be(adv.position.1)?;
                }
            }

            if *version < JavaMinecraftVersion::V_1_20_2 {
                write.write_var_int(&VarInt(adv.criteria.len() as i32))?;
                for crit in adv.criteria.keys() {
                    write.write_string(crit)?;
                }
            }

            write.write_var_int(&VarInt(adv.requirements.requirements.len() as i32))?;
            for req in &adv.requirements.requirements {
                write.write_var_int(&VarInt(req.len() as i32))?;
                for r in req {
                    write.write_string(r)?;
                }
            }

            if *version >= JavaMinecraftVersion::V_1_20 {
                write.write_bool(adv.sends_telemetry_event)?;
            }

            // Since 26.3 the position in the advancement tree is sent per advancement instead of
            // being part of its display.
            if *version >= JavaMinecraftVersion::V_26_3 {
                let (x, y) = adv.position;
                write.write_f32_be(x)?;
                write.write_f32_be(y)?;
            }
        }

        write.write_var_int(&VarInt(self.removed.len() as i32))?;
        for rem in &self.removed {
            write.write_string(&rem.to_string())?;
        }

        write.write_var_int(&VarInt(self.progress.len() as i32))?;
        for prog in &self.progress {
            write.write_string(&prog.id.to_string())?;
            write.write_var_int(&VarInt(prog.progress.len() as i32))?;
            for crit in &prog.progress {
                write.write_string(&crit.criterion_id)?;
                let has_date = crit.achieve_date.is_some();
                write.write_bool(has_date)?;
                if let Some(date) = crit.achieve_date {
                    write.write_i64_be(date)?;
                }
            }
        }

        if *version >= JavaMinecraftVersion::V_1_21_5 {
            write.write_bool(self.show_advancements)?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_definition_packet_matches_vanilla_26_4() -> Result<(), Box<dyn std::error::Error>> {
        let mut definition = AdvancementDefinition::decode(
            Identifier::parse("example:nested/test")?,
            r#"{"criteria":{"a":{"trigger":"minecraft:impossible"}}}"#,
        )?;
        definition.position = (2.0, 3.5);
        let packet = CUpdateAdvancements::new(
            true,
            vec![Arc::new(definition)],
            vec![],
            vec![Identifier::parse("other:removed")?],
            true,
        );
        let mut bytes = Vec::new();
        packet.write_packet_data(&mut bytes, &JavaMinecraftVersion::V_26_4)?;
        // ClientboundUpdateAdvancementsPacket.STREAM_CODEC from the official 26.4 server.
        let expected = [
            1, 1, 19, 101, 120, 97, 109, 112, 108, 101, 58, 110, 101, 115, 116, 101, 100, 47, 116,
            101, 115, 116, 0, 0, 1, 1, 1, 97, 0, 64, 0, 0, 0, 64, 96, 0, 0, 1, 13, 111, 116, 104,
            101, 114, 58, 114, 101, 109, 111, 118, 101, 100, 0, 1,
        ];
        assert_eq!(bytes, expected);
        Ok(())
    }
    #[test]
    fn full_display_packet_matches_vanilla_26_4() -> Result<(), Box<dyn std::error::Error>> {
        use crate::ser::{NetworkReadExt, NetworkReadSliceExt};
        let mut definition = AdvancementDefinition::decode(
            Identifier::parse("example:nested/test")?,
            r#"{
                "parent":"example:root",
                "criteria":{"a":{"trigger":"minecraft:impossible"}},
                "display":{
                    "icon":{"id":"minecraft:diamond","count":2,"components":{
                        "minecraft:custom_name":{"text":"Named","italic":false}
                    }},
                    "title":{"text":"Title","bold":true,"extra":[{"text":"!","color":"red"}]},
                    "description":{"translate":"test.description","with":["one"]},
                    "frame":"challenge","show_toast":false,"hidden":true
                }
            }"#,
        )?;
        definition.position = (2.0, 3.5);
        let packet = CUpdateAdvancements::new(
            true,
            vec![Arc::new(definition)],
            vec![],
            vec![Identifier::parse("other:removed")?],
            true,
        );
        let version = JavaMinecraftVersion::V_26_4;
        let mut bytes = Vec::new();
        packet.write_packet_data(&mut bytes, &version)?;
        // Official STREAM_CODEC output; compare compound tags independently of key order.
        let expected = [
            1, 1, 19, 101, 120, 97, 109, 112, 108, 101, 58, 110, 101, 115, 116, 101, 100, 47, 116,
            101, 115, 116, 1, 12, 101, 120, 97, 109, 112, 108, 101, 58, 114, 111, 111, 116, 1, 10,
            9, 0, 5, 101, 120, 116, 114, 97, 10, 0, 0, 0, 1, 8, 0, 5, 99, 111, 108, 111, 114, 0, 3,
            114, 101, 100, 8, 0, 4, 116, 101, 120, 116, 0, 1, 33, 0, 8, 0, 4, 116, 101, 120, 116,
            0, 5, 84, 105, 116, 108, 101, 1, 0, 4, 98, 111, 108, 100, 1, 0, 10, 9, 0, 4, 119, 105,
            116, 104, 8, 0, 0, 0, 1, 0, 3, 111, 110, 101, 8, 0, 9, 116, 114, 97, 110, 115, 108, 97,
            116, 101, 0, 16, 116, 101, 115, 116, 46, 100, 101, 115, 99, 114, 105, 112, 116, 105,
            111, 110, 0, 139, 8, 2, 1, 0, 6, 10, 8, 0, 4, 116, 101, 120, 116, 0, 5, 78, 97, 109,
            101, 100, 1, 0, 6, 105, 116, 97, 108, 105, 99, 0, 0, 1, 0, 0, 0, 4, 1, 1, 1, 97, 0, 64,
            0, 0, 0, 64, 96, 0, 0, 1, 13, 111, 116, 104, 101, 114, 58, 114, 101, 109, 111, 118,
            101, 100, 0, 1,
        ];
        let mut actual = bytes.as_slice();
        let mut vanilla = expected.as_slice();
        let header_length = b"\x01\x01\x13example:nested/test\x01\x0cexample:root\x01".len();
        assert_eq!(&actual[..header_length], &vanilla[..header_length]);
        actual = &actual[header_length..];
        vanilla = &vanilla[header_length..];
        assert_eq!(actual.get_nbt(&version)?, vanilla.get_nbt(&version)?);
        assert_eq!(actual.get_nbt(&version)?, vanilla.get_nbt(&version)?);
        // Item ID, template count, added/removed component counts and custom-name component ID.
        for _ in 0..5 {
            assert_eq!(actual.get_var_int()?, vanilla.get_var_int()?);
        }
        assert_eq!(actual.get_nbt(&version)?, vanilla.get_nbt(&version)?);
        assert_eq!(actual, vanilla);
        Ok(())
    }
}
