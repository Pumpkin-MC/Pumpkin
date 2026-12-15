use std::{
    collections::HashMap,
    io::{Error, Write},
};

use crate::{
    bedrock::{packets::client::entity_data_key, types::MetadataValue},
    codec::var_uint::VarUInt,
    serial::PacketWrite,
};

/// A map of metadata property keys to their typed values.
#[derive(Clone)]
pub struct SyncedActorDataList(pub HashMap<u32, MetadataValue>);

impl Default for SyncedActorDataList {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncedActorDataList {
    #[must_use]
    pub fn new() -> Self {
        Self(HashMap::new())
    }
}

impl SyncedActorDataList {
    pub fn set(&mut self, key: u32, value: MetadataValue) {
        self.0.insert(key, value);
    }

    /// Lays `other` over `self`. Flag words are OR'd so base flags (gravity, collision, ...)
    /// survive, every other key is replaced.
    pub fn merge(&mut self, other: Self) {
        for (key, value) in other.0 {
            let value = match (self.0.get(&key), value) {
                (Some(MetadataValue::Int64(base)), MetadataValue::Int64(extra))
                    if key == entity_data_key::FLAGS || key == entity_data_key::FLAGS_TWO =>
                {
                    MetadataValue::Int64(base | extra)
                }
                (_, value) => value,
            };
            self.0.insert(key, value);
        }
    }

    pub fn set_flag(&mut self, key: u32, index: u8, value: bool) {
        if key == entity_data_key::PLAYER_FLAGS {
            let current_value = match self.0.get(&key) {
                Some(MetadataValue::Byte(v)) => *v,
                _ => 0,
            };
            let new_value = if value {
                current_value | (1i8 << index)
            } else {
                current_value & !(1i8 << index)
            };
            self.0.insert(key, MetadataValue::Byte(new_value));
        } else {
            let current_value = match self.0.get(&key) {
                Some(MetadataValue::Int64(v)) => *v,
                _ => 0,
            };
            let new_value = if value {
                current_value | (1i64 << index)
            } else {
                current_value & !(1i64 << index)
            };
            self.0.insert(key, MetadataValue::Int64(new_value));
        }
    }

    /// Sets an actor flag by index, automatically targeting [`entity_data_key::FLAGS`] for flags
    /// 0..63 and [`entity_data_key::FLAGS_TWO`] for flags 64..127.
    pub fn set_actor_flag(&mut self, flag_index: u32, value: bool) {
        if flag_index < 64 {
            self.set_flag(entity_data_key::FLAGS, flag_index as u8, value);
        } else {
            self.set_flag(entity_data_key::FLAGS_TWO, (flag_index - 64) as u8, value);
        }
    }
}

impl PacketWrite for SyncedActorDataList {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarUInt(self.0.len() as u32).write(writer)?;

        for (key, value) in &self.0 {
            VarUInt(*key).write(writer)?;
            VarUInt(value.type_id()).write(writer)?;
            (value.type_id() as u8).write(writer)?;
            value.write(writer)?;
        }
        Ok(())
    }
}
