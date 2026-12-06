// Last verified for v2169

use std::{borrow::Cow, io::Error};

use pumpkin_macros::packet;

use crate::{
    codec::{var_uint::VarUInt, var_ulong::VarULong},
    serial::{PacketRead, PacketWrite, read_str_slice},
};

/// Sent by the server to update an entity's attribute values (e.g. health, absorption, movement speed, hunger).
#[derive(PacketRead, PacketWrite)]
#[packet(29)]
pub struct CUpdateAttributes {
    /// Runtime entity ID of the target actor.
    pub target_runtime_id: VarULong,
    /// List of attributes with their current bounds, values, and modifiers.
    pub attribute_list: Vec<AttributeData>,
    /// Simulation tick number for sync verification.
    pub tick: VarULong,
}

impl CUpdateAttributes {
    /// Projects an already translated packet onto the other attributes for this actor.
    ///
    /// # Errors
    /// Returns an error if the payload does not match the recipient protocol.
    pub fn without_attribute<'a>(
        payload: &'a [u8],
        actor: VarULong,
        protocol: u32,
        name: &str,
    ) -> Result<Option<Cow<'a, [u8]>>, Error> {
        const DEFAULT_BOUNDS_PROTOCOL: u32 = 729;

        let mut input = payload;
        if VarULong::read(&mut input)? != actor {
            return Ok(Some(Cow::Borrowed(payload)));
        }
        let actor_end = payload.len() - input.len();
        let count = VarUInt::read(&mut input)?.0;
        let value_bytes = if protocol < DEFAULT_BOUNDS_PROTOCOL {
            16
        } else {
            24
        };
        if count as usize > input.len() / (value_bytes + 2) {
            return Err(Error::other("Invalid attribute count"));
        }
        let mut entries = Vec::new();
        let mut kept = 0;
        for _ in 0..count {
            let start = input;
            input = input
                .get(value_bytes..)
                .ok_or_else(|| Error::other("Missing attribute values"))?;
            let attribute_name = read_str_slice(&mut input)?;
            Vec::<AttributeModifier>::read(&mut input)?;
            if attribute_name != name {
                kept += 1;
                entries.extend_from_slice(&start[..start.len() - input.len()]);
            }
        }
        let tick = input;
        VarULong::read(&mut input)?;
        if !input.is_empty() {
            return Err(Error::other("Unexpected attribute data after tick"));
        }
        if kept == count {
            return Ok(Some(Cow::Borrowed(payload)));
        }
        if kept == 0 {
            return Ok(None);
        }
        let mut projected = Vec::with_capacity(payload.len());
        projected.extend_from_slice(&payload[..actor_end]);
        VarUInt(kept).write(&mut projected)?;
        projected.extend_from_slice(&entries);
        projected.extend_from_slice(tick);
        Ok(Some(Cow::Owned(projected)))
    }
}

/// Detailed specification of an entity attribute and its active modifiers.
#[derive(PacketRead, PacketWrite)]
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
    pub name: String,
    /// Active modifiers altering this attribute.
    pub modifiers: Vec<AttributeModifier>,
}

/// An attribute modifier that adjusts an attribute by addition or multiplication.
#[derive(PacketRead, PacketWrite)]
pub struct AttributeModifier {
    /// Unique identifier for the modifier.
    pub id: String,
    /// Human-readable modifier name.
    pub name: String,
    /// Numeric modifier amount.
    pub amount: f32,
    /// Mathematical operation (addition, multiply base, multiply total).
    pub operation: i32,
    /// Modifier operand type index.
    pub operand: i32,
    /// Whether the modifier persists across save/load sessions.
    pub is_serializable: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_round_trip_with_modifier_and_tick() -> Result<(), Box<dyn std::error::Error>> {
        let packet = CUpdateAttributes {
            target_runtime_id: VarULong(150),
            attribute_list: vec![AttributeData {
                min_value: 1.0,
                max_value: 16.0,
                current_value: 3.0,
                default_min_value: 2.0,
                default_max_value: 32.0,
                default_value: 4.0,
                name: "minecraft:health".into(),
                modifiers: vec![AttributeModifier {
                    id: "example:test".into(),
                    name: "Test".into(),
                    amount: 0.25,
                    operation: 1,
                    operand: 2,
                    is_serializable: true,
                }],
            }],
            tick: VarULong(300),
        };
        let mut bytes = Vec::new();
        packet.write(&mut bytes)?;
        let mut data = bytes.as_slice();
        let decoded = CUpdateAttributes::read(&mut data)?;
        assert!(data.is_empty());
        assert_eq!(decoded.target_runtime_id, packet.target_runtime_id);
        assert_eq!(decoded.tick, packet.tick);
        let [attribute] = decoded.attribute_list.as_slice() else {
            return Err("expected one attribute".into());
        };
        assert_eq!(attribute.name, "minecraft:health");
        assert_eq!(
            [
                attribute.min_value.to_bits(),
                attribute.max_value.to_bits(),
                attribute.current_value.to_bits(),
                attribute.default_min_value.to_bits(),
                attribute.default_max_value.to_bits(),
                attribute.default_value.to_bits(),
            ],
            [1.0f32, 16.0, 3.0, 2.0, 32.0, 4.0].map(f32::to_bits),
        );
        let [modifier] = attribute.modifiers.as_slice() else {
            return Err("expected one modifier".into());
        };
        assert_eq!(modifier.id, "example:test");
        assert_eq!(modifier.name, "Test");
        assert_eq!(modifier.amount.to_bits(), 0.25f32.to_bits());
        assert_eq!(modifier.operation, 1);
        assert_eq!(modifier.operand, 2);
        assert!(modifier.is_serializable);
        Ok(())
    }

    #[test]
    fn stale_attribute_projection_keeps_the_recipients_wire_format() -> Result<(), Error> {
        let actor = VarULong(123);
        let health = "minecraft:health";
        let attack = "minecraft:attack_damage";
        for (protocol, fields) in [(728, 4), (729, 6)] {
            let encode = |names: &[&str]| -> Result<Vec<u8>, Error> {
                let mut payload = Vec::new();
                actor.write(&mut payload)?;
                VarUInt(names.len() as u32).write(&mut payload)?;
                for name in names {
                    for _ in 0..fields {
                        20.0f32.write(&mut payload)?;
                    }
                    name.to_string().write(&mut payload)?;
                    if *name == health {
                        // One modifier with distinct string lengths, amount, operation and operand.
                        payload.extend_from_slice(&[
                            1, 2, b'i', b'd', 1, b'n', 0, 0, 0xc0, 0x3f, 1, 0, 0, 0, 2, 0, 0, 0, 1,
                        ]);
                    } else {
                        VarUInt(0).write(&mut payload)?;
                    }
                }
                VarULong(456).write(&mut payload)?;
                Ok(payload)
            };
            let payload = encode(&[health, attack])?;
            let expected = encode(&[health])?;
            assert_eq!(
                CUpdateAttributes::without_attribute(&payload, actor, protocol, attack)?.as_deref(),
                Some(expected.as_slice()),
            );
            let payload = encode(&[attack])?;
            assert!(
                CUpdateAttributes::without_attribute(&payload, actor, protocol, attack)?.is_none()
            );
        }
        Ok(())
    }

    #[test]
    fn update_attributes_round_trips_multiple_attributes_and_a_modifier()
    -> Result<(), std::io::Error> {
        let attribute = |name: &str, value, modifiers| AttributeData {
            min_value: 0.0,
            max_value: 40.0,
            current_value: value,
            default_min_value: 1.0,
            default_max_value: 20.0,
            default_value: 10.0,
            name: name.into(),
            modifiers,
        };
        let packet = CUpdateAttributes {
            target_runtime_id: VarULong(123),
            attribute_list: vec![
                attribute("minecraft:health", 18.0, Vec::new()),
                attribute(
                    "minecraft:attack_damage",
                    12.0,
                    vec![AttributeModifier {
                        id: "pumpkin:test".into(),
                        name: "test modifier".into(),
                        amount: 2.0,
                        operation: 1,
                        operand: 2,
                        is_serializable: true,
                    }],
                ),
            ],
            tick: VarULong(456),
        };
        let mut bytes = Vec::new();
        packet.write(&mut bytes)?;
        let input = &mut bytes.as_slice();
        let decoded = CUpdateAttributes::read(input)?;
        assert!(input.is_empty());
        assert_eq!(decoded.target_runtime_id, packet.target_runtime_id);
        assert_eq!(decoded.tick, packet.tick);
        assert_eq!(decoded.attribute_list.len(), 2);
        let mut round_trip = Vec::new();
        decoded.write(&mut round_trip)?;
        assert_eq!(round_trip, bytes);
        Ok(())
    }
}
