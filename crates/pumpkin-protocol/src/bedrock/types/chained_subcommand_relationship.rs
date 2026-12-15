use crate::{codec::var_uint::VarUInt, serial::PacketWrite};

/// Relationship between a chained subcommand value and argument flags.
#[derive(PacketWrite)]
pub struct ChainedSubcommandRelationship {
    /// Index into the `ChainedSubcommandValues` flat list.
    pub index: VarUInt,
    /// Argument type flags (basic types only, no `ARG_FLAG`_* modifiers).
    pub value: VarUInt,
}
