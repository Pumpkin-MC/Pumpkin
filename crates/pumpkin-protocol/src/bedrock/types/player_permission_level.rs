use crate::serial::PacketWrite;

/// Player permission level representing their world access rights.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
#[repr(i8)]
pub enum PlayerPermissionLevel {
    Visitor = 0,
    Member = 1,
    Operator = 2,
    Custom = 3,
}
