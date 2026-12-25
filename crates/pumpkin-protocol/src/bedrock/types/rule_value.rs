use crate::serial::PacketWrite;

// TODO: flesh out RuleValue
#[derive(Clone, Copy, PacketWrite)]
#[repr(u32)]
#[serial(varint)]
pub enum RuleValue {
    Null = 0,
}
