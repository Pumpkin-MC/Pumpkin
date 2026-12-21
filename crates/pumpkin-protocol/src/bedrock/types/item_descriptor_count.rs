use crate::serial::PacketWrite;

const ANY_AUX_VALUE: i32 = 32767;

#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
pub struct ItemDescriptorEntry {
    pub key: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
pub struct ItemDescriptorCount {
    pub descriptor: Vec<ItemDescriptorEntry>,
    #[serial(varint)]
    pub aux_value: i32,
    #[serial(varint)]
    pub stack_size: i32,
}

impl ItemDescriptorCount {
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            descriptor: Vec::new(),
            aux_value: ANY_AUX_VALUE,
            stack_size: 0,
        }
    }

    #[must_use]
    pub fn item(identifier: String, metadata_value: i32) -> Self {
        Self {
            descriptor: vec![ItemDescriptorEntry {
                key: "name".to_string(),
                value: identifier,
            }],
            aux_value: metadata_value,
            stack_size: 1,
        }
    }

    #[must_use]
    pub fn tag(identifier: String) -> Self {
        Self {
            descriptor: vec![ItemDescriptorEntry {
                key: "item_tag".to_string(),
                value: identifier,
            }],
            aux_value: ANY_AUX_VALUE,
            stack_size: 1,
        }
    }
}
