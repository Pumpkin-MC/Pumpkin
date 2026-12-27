// Last verified for v2259

use pumpkin_macros::packet;

use crate::{bedrock::types::AttributeData, serial::PacketWrite};

/// Sent by the server to update an entity's attribute values (e.g. health, absorption, movement speed, hunger).
#[derive(PacketWrite)]
#[packet(29)]
pub struct CUpdateAttributes {
    /// Runtime entity ID of the target actor.
    #[serial(varint)]
    pub target_runtime_id: u64,
    /// List of attributes with their current bounds, values, and modifiers.
    pub attribute_list: Vec<AttributeData>,
    /// Simulation tick number for sync verification.
    #[serial(varint)]
    pub tick: u64,
}
