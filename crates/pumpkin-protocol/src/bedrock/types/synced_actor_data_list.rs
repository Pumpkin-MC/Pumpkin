use crate::{
    bedrock::{
        packets::client::entity_data_key,
        types::{DataItemEntry, MetadataValue},
    },
    serial::PacketWrite,
};

/// A map of metadata property keys to their typed values.
#[derive(Clone, PacketWrite)]
pub struct SyncedActorDataList(pub Vec<DataItemEntry>);

impl Default for SyncedActorDataList {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncedActorDataList {
    #[must_use]
    pub const fn new() -> Self {
        Self(Vec::new())
    }
}

impl SyncedActorDataList {
    #[must_use]
    pub fn get(&self, key: u32) -> Option<&MetadataValue> {
        self.0
            .iter()
            .find(|entry| entry.id == key)
            .map(|entry| &entry.payload)
    }

    pub fn set(&mut self, key: u32, value: MetadataValue) {
        let entry = DataItemEntry::new(key, value);
        match self.0.iter_mut().find(|existing| existing.id == key) {
            Some(existing) => *existing = entry,
            None => self.0.push(entry),
        }
    }

    /// Lays `other` over `self`. Flag words are OR'd so base flags (gravity, collision, ...)
    /// survive, every other key is replaced.
    pub fn merge(&mut self, other: Self) {
        for DataItemEntry {
            id: key, payload, ..
        } in other.0
        {
            let value = match (self.get(key), payload) {
                (Some(MetadataValue::Int64(base)), MetadataValue::Int64(extra))
                    if key == entity_data_key::FLAGS || key == entity_data_key::FLAGS_TWO =>
                {
                    MetadataValue::Int64(base | extra)
                }
                (_, value) => value,
            };
            self.set(key, value);
        }
    }

    pub fn set_flag(&mut self, key: u32, index: u8, value: bool) {
        if key == entity_data_key::PLAYER_FLAGS {
            let current_value = match self.get(key) {
                Some(MetadataValue::Byte(v)) => *v,
                _ => 0,
            };
            let new_value = if value {
                current_value | (1i8 << index)
            } else {
                current_value & !(1i8 << index)
            };
            self.set(key, MetadataValue::Byte(new_value));
        } else {
            let current_value = match self.get(key) {
                Some(MetadataValue::Int64(v)) => *v,
                _ => 0,
            };
            let new_value = if value {
                current_value | (1i64 << index)
            } else {
                current_value & !(1i64 << index)
            };
            self.set(key, MetadataValue::Int64(new_value));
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
