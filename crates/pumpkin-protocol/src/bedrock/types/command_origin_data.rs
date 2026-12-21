use std::borrow::Cow;

use uuid::Uuid;

use crate::serial::{PacketRead, PacketReadSlice};

/// Metadata describing the origin and sender of an executed command.
#[derive(Debug, PacketRead, PacketReadSlice)]
pub struct CommandOriginData<'a> {
    /// Origin type string (e.g. `player`, `command_block`, `server`).
    pub r#type: Cow<'a, str>,
    /// UUID uniquely identifying the sender instance.
    pub uuid: Uuid,
    /// Request identifier string for correlating command outputs.
    #[serial(max_length = 39)]
    pub request_id: Cow<'a, str>,
    /// Entity unique ID of the player executing the command, if applicable.
    pub player_id: i64,
}
