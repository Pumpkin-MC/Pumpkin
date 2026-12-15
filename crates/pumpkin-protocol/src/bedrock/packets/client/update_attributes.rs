// Last verified for v2169

use pumpkin_macros::packet;

use crate::{bedrock::types::AttributeData, codec::var_ulong::VarULong, serial::PacketWrite};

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
