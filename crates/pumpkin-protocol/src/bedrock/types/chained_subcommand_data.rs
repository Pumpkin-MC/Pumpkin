use crate::{bedrock::types::ChainedSubcommandRelationship, serial::PacketWrite};

/// Represents a subcommand that can chain commands, e.g. `/execute`.
#[derive(PacketWrite)]
pub struct ChainedSubcommandData {
    /// Name of the chained subcommand.
    pub name: String,
    /// Value and type relationships for this subcommand.
    pub subcommand_values: Vec<ChainedSubcommandRelationship>,
}
