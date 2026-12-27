use crate::serial::PacketWrite;

/// Describes an attachment link between two entities, such as a player riding a vehicle.
#[derive(Default, Clone, PacketWrite)]
pub struct ActorLink {
    /// Unique entity ID of the vehicle / entity being ridden.
    #[serial(varint)]
    pub ridden_unique_id: i64,
    /// Unique entity ID of the passenger / rider.
    #[serial(varint)]
    pub rider_unique_id: i64,
    /// Type of link (e.g. 0 for passenger, 1 for vehicle).
    pub link_type: u8,
    /// Whether the link takes effect immediately without smooth transition.
    pub immediate: bool,
    /// Whether the link was initiated by the passenger entity.
    pub rider_initiated: bool,
    /// Rotational velocity applied to the vehicle.
    pub vehicle_angular_velocity: f32,
}
