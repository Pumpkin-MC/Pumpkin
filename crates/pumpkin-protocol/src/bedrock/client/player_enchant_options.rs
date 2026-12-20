use pumpkin_macros::packet;
use std::io::{Error, Write};

use crate::{codec::var_uint::VarUInt, serial::PacketWrite};

/// Single enchantment entry inside a [`BedrockEnchantOption`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BedrockEnchantData {
    /// Bedrock numeric enchantment ID.
    pub id: u8,
    /// Enchantment level (1-based).
    pub level: u8,
}

impl BedrockEnchantData {
    fn write_to<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        writer.write_all(&[self.id, self.level])
    }
}

/// One selectable option displayed in the Bedrock enchanting table UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BedrockEnchantOption {
    /// Experience level cost shown on the option button.
    pub cost: u32,
    /// Enchantment table slot index (`0..=2`).
    pub slot: i32,
    /// Enchantments applied to worn equipment.
    pub equip_enchantments: Vec<BedrockEnchantData>,
    /// Enchantments applied to held items.
    pub held_enchantments: Vec<BedrockEnchantData>,
    /// Enchantments applied to the player.
    pub self_enchantments: Vec<BedrockEnchantData>,
    /// Option hint text shown in the enchanting UI.
    pub name: String,
    /// Unique identifier sent back by the client when it picks this option.
    pub option_id: u32,
}

impl BedrockEnchantOption {
    fn write_list<W: Write>(writer: &mut W, list: &[BedrockEnchantData]) -> Result<(), Error> {
        VarUInt(list.len() as u32).write(writer)?;
        for entry in list {
            entry.write_to(writer)?;
        }
        Ok(())
    }

    fn write_to<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarUInt(self.cost).write(writer)?;
        writer.write_all(&self.slot.to_le_bytes())?;
        Self::write_list(writer, &self.equip_enchantments)?;
        Self::write_list(writer, &self.held_enchantments)?;
        Self::write_list(writer, &self.self_enchantments)?;
        VarUInt(self.name.len() as u32).write(writer)?;
        writer.write_all(self.name.as_bytes())?;
        VarUInt(self.option_id).write(writer)?;
        Ok(())
    }
}

/// Sent by the server to populate or clear the enchanting table options in Bedrock Edition.
#[derive(Debug, Clone, PartialEq, Eq)]
#[packet(146)]
pub struct CPlayerEnchantOptions {
    /// Available enchanting options. Send an empty list to clear the table UI.
    pub options: Vec<BedrockEnchantOption>,
}

impl CPlayerEnchantOptions {
    #[must_use]
    pub const fn new(options: Vec<BedrockEnchantOption>) -> Self {
        Self { options }
    }

    #[must_use]
    pub const fn empty() -> Self {
        Self {
            options: Vec::new(),
        }
    }
}

impl PacketWrite for CPlayerEnchantOptions {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarUInt(self.options.len() as u32).write(writer)?;
        for option in &self.options {
            option.write_to(writer)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_enchant_options_encodes_zero_length() {
        let mut buf = Vec::new();
        CPlayerEnchantOptions::empty().write(&mut buf).unwrap();
        assert_eq!(buf, vec![0x00]);
    }

    #[test]
    fn populated_enchant_option_encodes_expected_bytes() {
        let packet = CPlayerEnchantOptions::new(vec![BedrockEnchantOption {
            cost: 12,
            slot: 1,
            equip_enchantments: vec![BedrockEnchantData { id: 2, level: 2 }],
            held_enchantments: Vec::new(),
            self_enchantments: Vec::new(),
            name: "feather_falling II".to_string(),
            option_id: 1,
        }]);
        let mut buf = Vec::new();
        packet.write(&mut buf).unwrap();

        let mut expected = vec![
            0x01, // 1 option
            12,   // cost = 12
            0x01, 0x00, 0x00, 0x00, // slot = 1 (LE i32)
            0x01, // 1 equip enchantment
            0x02, 0x02, // feather_falling (2), level 2
            0x00, // 0 held enchantments
            0x00, // 0 self enchantments
            18,   // name length
        ];
        expected.extend_from_slice(b"feather_falling II");
        expected.push(0x01); // option_id = 1
        assert_eq!(buf, expected);
    }
}
