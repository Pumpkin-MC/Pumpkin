use crate::{codec::var_uint::VarUInt, serial::PacketWrite};

// TODO: flesh out RuleValue
pub enum RuleValue {
    Null,
}

impl PacketWrite for RuleValue {
    fn write<W: std::io::prelude::Write>(&self, writer: &mut W) -> Result<(), std::io::Error> {
        VarUInt(0).write(writer)
    }
}
