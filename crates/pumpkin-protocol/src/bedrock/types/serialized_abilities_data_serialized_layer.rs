use crate::serial::PacketWrite;

/// A single ability layer defining movement speeds and allowed action bitflags.
#[derive(Default, Clone, PacketWrite)]
pub struct SerializedAbilitiesDataSerializedLayer {
    /// Layer type index (such as base, spectator, or creative).
    pub serialized_layer: u16,
    /// Bitmask of abilities configured for this layer.
    pub abilities_set: u32,
    /// Current boolean values for the configured abilities bitmask.
    pub ability_value: u32,
    /// Flying speed multiplier.
    pub fly_speed: f32,
    /// Vertical flying speed multiplier.
    pub vertical_fly_speed: f32,
    /// Walking speed multiplier.
    pub walk_speed: f32,
}
