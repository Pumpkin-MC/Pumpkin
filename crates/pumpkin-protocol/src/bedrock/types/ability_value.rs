use crate::serial::PacketRead;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketRead)]
#[repr(u8)]
pub enum AbilityValueType {
    Unset = 0,
    Bool = 1,
    Float = 2,
}
