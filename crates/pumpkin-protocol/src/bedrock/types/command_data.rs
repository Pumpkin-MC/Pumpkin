use crate::{
    bedrock::{
        enum_as_str::EnumAsStr, packets::client::CommandPermissionLevel, types::OverloadData,
    },
    serial::PacketWrite,
};

/// Metadata, permissions, aliases, and argument overloads for a single registered command.
#[derive(PacketWrite)]
pub struct CommandData {
    /// Canonical command name (without leading slash).
    pub name: String,
    /// Human-readable description displayed in command help.
    pub description: String,
    /// Command behavior flags.
    pub flags: u16,
    /// Minimum permission level required to execute the command.
    pub permission_level: EnumAsStr<CommandPermissionLevel>,
    /// Index into enum table defining aliases for this command (-1 if none).
    pub alias_enum: i32,
    /// Indices of chained subcommands referenced by this command.
    pub command_data_chained_subcommand_indexes: Vec<u32>,
    /// Overload variants specifying acceptable argument sequences.
    pub overloads: Vec<OverloadData>,
}
