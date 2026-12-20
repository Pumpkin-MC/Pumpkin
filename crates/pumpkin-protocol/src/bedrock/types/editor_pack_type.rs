use pumpkin_macros::TryFromRepr;

use crate::serial::PacketWrite;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite, TryFromRepr)]
#[repr(u8)]
pub enum EditorPackType {
    None,
    Core,
    Annotation,
}

impl From<EditorPackType> for u8 {
    fn from(value: EditorPackType) -> Self {
        value as Self
    }
}
