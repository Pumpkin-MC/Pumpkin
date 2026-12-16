// Last verified for v2169

use std::borrow::Cow;

use pumpkin_macros::packet;

use crate::{codec::var_ulong::VarULong, serial::PacketWrite};

/// Sent by the server to update an entity's attribute values (e.g. health, absorption, movement speed, hunger).
#[derive(PacketWrite)]
#[packet(29)]
pub struct CUpdateAttributes {
    /// Runtime entity ID of the target actor.
    pub target_runtime_id: VarULong,
    /// List of attributes with their current bounds, values, and modifiers.
    pub attribute_list: Vec<AttributeData>,
    /// Simulation tick number for sync verification.
    pub tick: VarULong,
}

/// Detailed specification of an entity attribute and its active modifiers.
#[derive(PacketWrite)]
pub struct AttributeData {
    /// Minimum value the attribute can reach.
    pub min_value: f32,
    /// Maximum value the attribute can reach.
    pub max_value: f32,
    /// Current calculated attribute value.
    pub current_value: f32,
    /// Base minimum default value.
    pub default_min_value: f32,
    /// Base maximum default value.
    pub default_max_value: f32,
    /// Base default value without modifiers.
    pub default_value: f32,
    /// Identifier string for the attribute (e.g. `minecraft:health`).
    pub name: Cow<'static, str>,
    /// Active modifiers altering this attribute.
    pub modifiers: Vec<AttributeModifier>,
}

/// An attribute modifier that adjusts an attribute by addition or multiplication.
#[derive(PacketWrite)]
pub struct AttributeModifier {
    /// UUID of the modifier, as a string.
    pub id: Cow<'static, str>,
    /// Human-readable modifier name.
    pub name: Cow<'static, str>,
    /// Numeric modifier amount.
    pub amount: f32,
    /// `OPERATION_*`.
    pub operation: i32,
    /// `OPERAND_*`: the value the modifier applies to.
    pub operand: i32,
    /// Whether the modifier persists across save/load sessions.
    pub is_serializable: bool,
}

impl AttributeModifier {
    pub const OPERATION_ADDITION: i32 = 0;
    pub const OPERATION_MULTIPLY_BASE: i32 = 1;
    pub const OPERATION_MULTIPLY_TOTAL: i32 = 2;
    pub const OPERAND_MIN: i32 = 0;
    pub const OPERAND_MAX: i32 = 1;
    pub const OPERAND_CURRENT: i32 = 2;
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::{AttributeData, AttributeModifier};
    use crate::bedrock::client::add_actor::SyncedAttribute;
    use crate::serial::PacketWrite;

    fn encoded(value: &impl PacketWrite) -> Vec<u8> {
        let mut buf = Vec::new();
        value.write(&mut buf).unwrap();
        buf
    }

    /// A length-prefixed string, as the `String` fields wrote it before.
    fn string(text: &str) -> Vec<u8> {
        encoded(&text.to_owned())
    }

    fn attribute(name: Cow<'static, str>, modifier: Cow<'static, str>) -> AttributeData {
        AttributeData {
            min_value: 0.0,
            max_value: 20.0,
            current_value: 4.0,
            default_min_value: 0.0,
            default_max_value: 20.0,
            default_value: 20.0,
            name,
            modifiers: vec![AttributeModifier {
                id: modifier.clone(),
                name: modifier,
                amount: 2.0,
                operation: AttributeModifier::OPERATION_ADDITION,
                operand: AttributeModifier::OPERAND_CURRENT,
                is_serializable: false,
            }],
        }
    }

    #[test]
    fn borrowed_and_owned_names_encode_as_plain_strings() {
        let borrowed = encoded(&attribute(
            Cow::Borrowed("minecraft:health"),
            Cow::Borrowed("test:boost"),
        ));
        let owned = encoded(&attribute(
            Cow::Owned("minecraft:health".to_owned()),
            Cow::Owned("test:boost".to_owned()),
        ));
        assert_eq!(borrowed, owned);

        // The name follows the six floats.
        let name = string("minecraft:health");
        assert_eq!(&borrowed[6 * 4..6 * 4 + name.len()], name.as_slice());
        // Modifier id and name come right after the modifier count (one byte).
        let modifier = string("test:boost");
        let start = 6 * 4 + name.len() + 1;
        assert_eq!(
            &borrowed[start..start + modifier.len()],
            modifier.as_slice()
        );
        let start = start + modifier.len();
        assert_eq!(
            &borrowed[start..start + modifier.len()],
            modifier.as_slice()
        );
    }

    #[test]
    fn synced_attribute_name_encodes_as_a_plain_string() {
        let synced = encoded(&SyncedAttribute {
            attribute_name: Cow::Borrowed("minecraft:absorption"),
            min_value: 0.0,
            current_value: 2.0,
            max_value: 16.0,
        });
        let name = string("minecraft:absorption");
        assert_eq!(&synced[..name.len()], name.as_slice());
        assert_eq!(synced.len(), name.len() + 3 * 4);
    }
}
