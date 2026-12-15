use crate::serial::PacketWrite;

/// An individual parameter definition within a command overload.
#[derive(Clone, PacketWrite)]
pub struct ParamData {
    /// Parameter name shown in command hints.
    pub name: String,
    /// Encodes type flags (`ARG_FLAG_VALID` | `ARG_FLAG_ENUM` | index, or raw type).
    pub parse_symbol: u32,
    /// Whether this parameter is optional.
    pub is_optional: bool,
    /// Parameter option byte bitflags.
    pub options: u8,
}

/// Bit flags for command argument parsing and symbol types.
pub mod arg_flags {
    /// Flag indicating the argument symbol is valid.
    pub const ARG_FLAG_VALID: u32 = 0x100000;
    /// Flag indicating the argument symbol references a fixed enum index.
    pub const ARG_FLAG_ENUM: u32 = 0x200000;
    /// Flag indicating the argument symbol references a postfix index.
    pub const ARG_FLAG_POSTFIX: u32 = 0x1000000;
    /// Flag indicating the argument symbol references a soft (dynamic) enum index.
    pub const ARG_FLAG_SOFT_ENUM: u32 = 0x4000000;
}

/// Identifiers for built-in Bedrock command argument types.
pub mod arg_types {
    pub const ARG_TYPE_INT: u32 = 0x01;
    pub const ARG_TYPE_FLOAT: u32 = 0x03;
    pub const ARG_TYPE_VALUE: u32 = 0x04;
    pub const ARG_TYPE_WILDCARD_INT: u32 = 0x05;
    pub const ARG_TYPE_OPERATOR: u32 = 0x06;
    pub const ARG_TYPE_COMPARE_OPERATOR: u32 = 0x07;
    pub const ARG_TYPE_TARGET: u32 = 0x08;
    pub const ARG_TYPE_WILDCARD_TARGET: u32 = 0x0a;
    pub const ARG_TYPE_FILE_PATH: u32 = 0x0f;
    pub const ARG_TYPE_INT_RANGE: u32 = 0x17;
    pub const ARG_TYPE_EQUIPMENT_SLOT: u32 = 0x26;
    pub const ARG_TYPE_STRING: u32 = 0x27;
    pub const ARG_TYPE_BLOCK_POS: u32 = 0x2d;
    pub const ARG_TYPE_ENTITY_POS: u32 = 0x2e;
    pub const ARG_TYPE_RAW_TEXT: u32 = 0x33;
    pub const ARG_TYPE_JSON: u32 = 0x36;
    pub const ARG_TYPE_MESSAGE: u32 = 0x3c;
    pub const ARG_TYPE_COMMAND: u32 = 0x46;
}
