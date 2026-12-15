use crate::serial::PacketRead;

#[derive(Debug, PacketRead)]
pub struct MismatchTransactionData;
