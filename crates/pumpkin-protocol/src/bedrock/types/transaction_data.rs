use crate::{
    bedrock::types::{
        InventoryAction, MismatchTransactionData, NormalTransactionData,
        ReleaseItemTransactionData, UseItemOnEntityTransactionData, UseItemTransactionData,
    },
    serial::PacketRead,
};

#[derive(Debug, PacketRead)]
#[repr(u32)]
#[serial(varint)]
pub enum TransactionData {
    Normal(NormalTransactionData) = 0,
    Mismatch(MismatchTransactionData) = 1,
    UseItem(UseItemTransactionData) = 2,
    UseItemOnEntity(UseItemOnEntityTransactionData) = 3,
    ReleaseItem(ReleaseItemTransactionData) = 4,
}

impl TransactionData {
    #[must_use]
    pub fn actions(&self) -> &[InventoryAction] {
        match self {
            Self::Normal(data) => &data.actions,
            Self::Mismatch(data) => &data.actions,
            Self::UseItem(data) => &data.actions,
            Self::UseItemOnEntity(data) => &data.actions,
            Self::ReleaseItem(data) => &data.actions,
        }
    }
}
