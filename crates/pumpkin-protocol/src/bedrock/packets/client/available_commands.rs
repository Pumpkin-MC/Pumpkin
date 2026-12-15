// Last verified for v2169

use crate::{
    bedrock::{enum_as_str::EnumAsStr, packets::client::CommandPermissionLevel, types::EnumData},
    codec::var_uint::VarUInt,
    serial::PacketWrite,
};
use pumpkin_macros::packet;

/// Advertises available console and chat commands, arguments, overloads, and auto-completion structures.
#[derive(PacketWrite)]
#[packet(76)]
pub struct CAvailableCommands {
    /// Global table of all unique string arguments and options referenced by command enums.
    pub enum_values: Vec<String>,
    /// Subcommand names supporting chained execution (e.g. `/execute`).
    pub chained_subcommand_values: Vec<String>,
    /// Suffix strings appended to command parameters.
    pub post_fixes: Vec<String>,
    /// Fixed enumeration definitions mapping enum names to indices in `enum_values`.
    pub enum_data: Vec<EnumData>,
    /// Chained subcommand definitions and argument relationships.
    pub chained_subcommand_data: Vec<ChainedSubcommandData>,
    /// Command specifications and overloads registered for the player.
    pub commands: Vec<CommandData>,
    /// Dynamic enumerations that can be updated at runtime without resending all commands.
    pub soft_enums: Vec<SoftEnumData>,
    /// Value constraints and restrictions applied to specific enum options.
    pub constraints: Vec<ConstrainedValueData>,
}
