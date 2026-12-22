use pumpkin_data::{game_rules::GameRule, packet::serverbound::play::SET_GAME_RULE};
use pumpkin_macros::java_packet;

use crate::{
    ServerPacket,
    codec::var_int::VarInt,
    ser::{NetworkReadExt, NetworkReadSliceExt, ReadingError},
};
use pumpkin_util::version::JavaMinecraftVersion;

/// Vanilla `ServerboundSetGameRulePacket` list limit since 26.4.1.
const MAX_ENTRIES: usize = 256;
/// Vanilla bound on the value string since 26.4.1.
const MAX_VALUE_LENGTH: usize = 64;

pub struct GameRuleEntry<'a> {
    pub game_rule: GameRule,
    pub value: &'a str,
}

#[java_packet(SET_GAME_RULE)]
pub struct SSetGameRule<'a> {
    pub entries: Vec<GameRuleEntry<'a>>,
}

impl<'a> ServerPacket<'a> for SSetGameRule<'a> {
    fn read(bytebuf: &mut &'a [u8], version: &JavaMinecraftVersion) -> Result<Self, ReadingError> {
        let by_registry_id = *version >= JavaMinecraftVersion::V_26_4_1;
        let count = bytebuf.get_var_int()?.0 as usize;
        if by_registry_id && count > MAX_ENTRIES {
            return Err(ReadingError::TooLarge(format!(
                "list has too many entries ({count} > {MAX_ENTRIES})"
            )));
        }
        let mut entries = Vec::with_capacity(count.min(GameRule::all().len()));
        for _ in 0..count {
            let (game_rule, value) = if by_registry_id {
                let id = bytebuf.get_var_int()?.0;
                let game_rule = usize::try_from(id)
                    .ok()
                    .and_then(GameRule::from_registry_id)
                    .ok_or_else(|| {
                        ReadingError::Message(format!("unknown game rule registry id {id}"))
                    })?;
                (
                    game_rule,
                    bytebuf.get_str_bounded_borrowed(MAX_VALUE_LENGTH)?,
                )
            } else {
                let key = bytebuf.get_str_borrowed()?;
                let key = key.strip_prefix("minecraft:").unwrap_or(key);
                let game_rule = GameRule::all()
                    .iter()
                    .find(|rule| rule.to_string() == key)
                    .ok_or_else(|| ReadingError::Message(format!("unknown game rule {key}")))?;
                (game_rule, bytebuf.get_str_borrowed()?)
            };
            entries.push(GameRuleEntry {
                game_rule: game_rule.clone(),
                value,
            });
        }
        Ok(Self { entries })
    }
}

impl crate::ClientPacket for SSetGameRule<'_> {
    fn write_packet_data(
        &self,
        mut write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), crate::ser::WritingError> {
        use crate::ser::NetworkWriteExt;
        write.write_var_int(&VarInt(self.entries.len() as i32))?;
        for entry in &self.entries {
            if *version >= JavaMinecraftVersion::V_26_4_1 {
                let id = GameRule::all()
                    .iter()
                    .position(|rule| *rule == entry.game_rule)
                    .unwrap_or_default();
                write.write_var_int(&VarInt(id as i32))?;
            } else {
                write.write_string(&format!("minecraft:{}", entry.game_rule))?;
            }
            write.write_string(entry.value)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_registry_id_since_26_4_1() {
        // command_blocks_work (id 5) comes before command_block_output (id 6) in the registry.
        let mut bytes: &[u8] = &[
            2, 5, 4, b't', b'r', b'u', b'e', 6, 5, b'f', b'a', b'l', b's', b'e',
        ];
        let packet = SSetGameRule::read(&mut bytes, &JavaMinecraftVersion::V_26_4_1).unwrap();
        assert_eq!(packet.entries[0].game_rule, GameRule::CommandBlocksWork);
        assert_eq!(packet.entries[1].game_rule, GameRule::CommandBlockOutput);
        assert_eq!(packet.entries[1].value, "false");
    }

    #[test]
    fn reads_resource_key_before_26_4_1() {
        let mut bytes: &[u8] = &[
            1, 9, b'm', b'o', b'b', b'_', b'd', b'r', b'o', b'p', b's', 4, b't', b'r', b'u', b'e',
        ];
        let packet = SSetGameRule::read(&mut bytes, &JavaMinecraftVersion::V_26_4).unwrap();
        assert_eq!(packet.entries[0].game_rule, GameRule::MobDrops);
    }

    #[test]
    fn rejects_unknown_registry_id() {
        let mut bytes: &[u8] = &[1, 127, 0];
        assert!(SSetGameRule::read(&mut bytes, &JavaMinecraftVersion::V_26_4_1).is_err());
    }
}
