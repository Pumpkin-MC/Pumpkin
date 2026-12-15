use crate::{bedrock::types::ParamData, serial::PacketWrite};

/// An overload variant describing a sequence of expected arguments.
#[derive(PacketWrite)]
pub struct OverloadData {
    /// Whether this overload is part of a chained command invocation.
    pub is_chaining: bool,
    /// Parameter specifications comprising this overload.
    pub parameter_data: Vec<ParamData>,
}
