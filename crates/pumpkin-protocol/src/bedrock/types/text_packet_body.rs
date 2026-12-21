use std::borrow::Cow;

use crate::{
    bedrock::types::{AuthorAndMessageType, MessageAndParamsType, MessageOnlyType},
    serial::{PacketRead, PacketReadSlice, PacketWrite},
};

#[derive(Debug, Clone, PartialEq, Eq, PacketRead, PacketReadSlice, PacketWrite)]
#[repr(u32)]
#[serial(varint)]
pub enum TextPacketBody<'a> {
    MessageOnly {
        r#type: MessageOnlyType,
        #[serial(min_length = 1, max_length = 65536)]
        message: Cow<'a, str>,
    } = 0,
    AuthorAndMessage {
        r#type: AuthorAndMessageType,
        #[serial(max_length = 256)]
        player_name: Cow<'a, str>,
        #[serial(min_length = 1, max_length = 65536)]
        message: Cow<'a, str>,
    } = 1,
    MessageAndParams {
        r#type: MessageAndParamsType,
        #[serial(min_length = 1, max_length = 65536)]
        message: Cow<'a, str>,
        #[serial(max_items = 4)]
        parameters: Vec<Cow<'a, str>>,
        queue: bool,
    } = 2,
}

impl<'a> TextPacketBody<'a> {
    #[must_use]
    pub fn into_message(self) -> Cow<'a, str> {
        match self {
            Self::MessageOnly { message, .. }
            | Self::AuthorAndMessage { message, .. }
            | Self::MessageAndParams { message, .. } => message,
        }
    }
}
