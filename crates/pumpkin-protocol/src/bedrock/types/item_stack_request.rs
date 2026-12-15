use crate::{bedrock::types::ItemStackRequestAction, codec::var_uint::VarUInt, serial::PacketRead};

use std::io::{Error, ErrorKind, Read};

use crate::VarInt;

/// An individual inventory request containing slot manipulation actions.
#[derive(Debug)]
pub struct ItemStackRequest {
    /// Client-assigned sequence ID identifying this request for response correlation.
    pub request_id: VarInt,
    /// Ordered actions that modify inventory slots (take, place, swap, craft, etc.).
    pub actions: Vec<ItemStackRequestAction>,
    /// Filter strings for text filtering when renaming items.
    pub filter_strings: Vec<String>,
    /// Reason code for profanity or server filtering checks.
    pub filter_cause: i32,
}

const MAX_COLLECTION_LENGTH: u32 = 1024;

fn collection_length<R: Read>(reader: &mut R, name: &str) -> Result<usize, Error> {
    let len = VarUInt::read(reader)?.0;
    if len > MAX_COLLECTION_LENGTH {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("{name} length {len} exceeds {MAX_COLLECTION_LENGTH}"),
        ));
    }
    Ok(len as usize)
}

impl PacketRead for ItemStackRequest {
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let request_id = VarInt::read(buf)?;
        let actions_len = collection_length(buf, "item stack request actions")?;
        let mut actions = Vec::with_capacity(actions_len);
        for _ in 0..actions_len {
            actions.push(ItemStackRequestAction::read(buf)?);
        }
        let filter_strings_len = collection_length(buf, "item stack request filters")?;
        let mut filter_strings = Vec::with_capacity(filter_strings_len);
        for _ in 0..filter_strings_len {
            filter_strings.push(String::read(buf)?);
        }
        let filter_cause = i32::read(buf)?;
        Ok(Self {
            request_id,
            actions,
            filter_strings,
            filter_cause,
        })
    }
}
