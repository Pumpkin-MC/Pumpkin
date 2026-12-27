use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::vector3::Vector3;

/// An event that occurs when a vehicle moves.
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct VehicleMoveEvent {
    /// The ID of the vehicle entity.
    pub vehicle_id: i32,
    /// Starting position.
    #[event(writable)]
    pub from: Vector3<f64>,
    /// Target position.
    #[event(writable)]
    pub to: Vector3<f64>,
}

impl VehicleMoveEvent {
    #[must_use]
    pub const fn new(vehicle_id: i32, from: Vector3<f64>, to: Vector3<f64>) -> Self {
        Self {
            vehicle_id,
            from,
            to,
            cancelled: false,
        }
    }
}
