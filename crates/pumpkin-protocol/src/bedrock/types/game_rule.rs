use crate::{bedrock::types::RuleValue, serial::PacketWrite};

/// An individual gamerule entry with its identifier, edit permission, and typed value.
#[derive(PacketWrite)]
pub struct GameRule {
    /// Name of the gamerule in lowercase (e.g. `showcoordinates`).
    pub rule_name: String,
    /// Whether players with operator permissions can edit this gamerule in-game.
    pub rule_can_be_modified: bool,
    /// Value associated with the gamerule.
    pub rule_value: RuleValue,
}
